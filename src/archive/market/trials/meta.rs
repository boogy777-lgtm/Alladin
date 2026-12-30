//! Журнал meta/1 расширяет support/1. Факты хранятся только в research_facts.
use super::{cut_time, run, study, timeline, Market, Protocol, Result, Settings};
use crate::{
    context::{Journal, Profile},
    frames::Frame,
    research::meta::{predict, report, Publication, Trial, METHOD},
};
use rusqlite::{params, OptionalExtension};

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS meta_runs(
    run INTEGER NOT NULL, method TEXT NOT NULL, profile TEXT NOT NULL,
    PRIMARY KEY(run,method)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS meta_forecasts(
    run INTEGER NOT NULL, method TEXT NOT NULL, batch INTEGER NOT NULL, contact INTEGER NOT NULL, data TEXT NOT NULL,
    PRIMARY KEY(run,method,batch)) WITHOUT ROWID;";

impl Market {
    /// Вызвать после research. При восстановлении решений из архива пакет
    /// событий ограничен cut, время получения — исходным моментом контакта.
    pub fn meta(
        &mut self,
        p: &Protocol,
        batch: i64,
        profile: &Profile,
        journal: &Journal,
        cut: u64,
    ) -> Result<Vec<Publication>> {
        if profile.primary != p.key || p.holdout.checked_sub(p.calibration).is_none_or(|s| s < 3) {
            return Err("meta/1 requires the research series and three tuning windows".into());
        }
        let (id, _) = run(&self.0, p)?.ok_or("missing research run")?;
        // Контекст читает ту же SQLite через Market. Все исходные срезы
        // неизменяемы, два одновременных писателя не заменяют друг друга.
        let tx = self.0.unchecked_transaction()?;
        tx.execute_batch(TABLES)?;
        let cfg = serde_json::to_string(profile)?;
        let saved = tx
            .query_row(
                "SELECT profile FROM meta_runs WHERE run=? AND method=?",
                params![id, METHOD],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        match saved {
            Some(s) if s != cfg => return Err("meta profile is frozen".into()),
            None => {
                // Даже до первого контакта не фиксируем непроверенный профиль.
                // При наличии решений evaluate ниже проверит его в этой же транзакции.
                let pending = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM forecasts WHERE run=? AND batch<=?)",
                    [id, batch],
                    |r| r.get::<_, bool>(0),
                )?;
                if !pending {
                    journal.evaluate(self, batch, cut, profile)?;
                }
                tx.execute(
                    "INSERT INTO meta_runs VALUES(?,?,?)",
                    params![id, METHOD, cfg],
                )?;
            }
            _ => {}
        }
        let mut rows = self.meta_journal(p, batch)?;
        let cfg = Settings {
            automatic: false,
            periods: vec![3],
            tolerance: 0,
            ..Settings::default()
        };
        let after = rows.last().map_or(0, |r| r.batch);
        for r in &super::entries(&tx, id, after, batch)? {
            let s = journal.evaluate(self, r.batch, cut, profile)?;
            let view = timeline(&tx, &p.key, r.batch)?;
            let state = study::on_view(&tx, &p.key, Frame::Native, view, &cfg, true)?.0;
            let touched = state.study.bands[0].interaction().map(|i| i.touched);
            let mut item = predict(p, &rows, r, &s, touched)?;
            tx.prepare_cached("INSERT INTO meta_forecasts VALUES(?,?,?,?,?)")?
                .execute(params![
                    id,
                    METHOD,
                    r.batch,
                    r.features.attempt.contact.bar.ts,
                    serde_json::to_string(&item)?
                ])?;
            item.fact = r.fact.clone();
            rows.push(item);
        }
        tx.commit()?;
        Ok(rows)
    }

    /// Прогноз хранится без факта. Старый срез не видит позднего подтверждения.
    pub fn meta_journal(&self, p: &Protocol, batch: i64) -> Result<Vec<Publication>> {
        cut_time(&self.0, batch)?;
        let (id, _) = run(&self.0, p)?
            .filter(|(_, cursor)| *cursor >= batch)
            .ok_or("research not ready")?;
        let mut q = self.0.prepare(
            "SELECT m.data, f.data FROM meta_forecasts m
             LEFT JOIN research_facts f ON m.run=f.run AND m.contact=f.contact AND f.batch<=?3
             WHERE m.run=?1 AND m.method=?2 AND m.batch<=?3 ORDER BY m.batch",
        )?;
        let mut rows = q.query(params![id, METHOD, batch])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let mut item: Publication = serde_json::from_str(row.get_ref(0)?.as_str()?)?;
            if let Some(raw) = row.get_ref(1)?.as_str_or_null()? {
                item.fact = Some(serde_json::from_str(raw)?);
            }
            items.push(item);
        }
        Ok(items)
    }

    /// Итог проверяют только на полном окне и на сохранённых решениях.
    pub fn meta_report(&self, p: &Protocol, batch: i64) -> Result<[Trial; 3]> {
        if cut_time(&self.0, batch)? < p.end {
            return Err("holdout is still open".into());
        }
        let rows = self.meta_journal(p, batch)?;
        let (id, _) = run(&self.0, p)?.ok_or("missing research run")?;
        let count = self.0.query_row(
            "SELECT count(*) FROM forecasts WHERE run=? AND batch<=?",
            [id, batch],
            |r| r.get::<_, usize>(0),
        )?;
        if rows.len() != count {
            return Err("missing meta publications".into());
        }
        Ok(report(p, &rows))
    }
}
