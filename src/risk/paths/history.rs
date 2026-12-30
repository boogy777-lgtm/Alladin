use super::*;
use crate::{
    archive::{
        market::{Adjustment, Market},
        Result,
    },
    research::{Protocol, HORIZON},
};

/// Общее движение синхронных рядов M5 в одной валюте. Окна читаются
/// из первого среза с фактом, независимо от более поздних исправлений.
pub fn history(
    db: &Market,
    p: &Protocol,
    batch: i64,
    portfolio: &Portfolio,
) -> Result<Vec<Weighted>> {
    let decision = db.decision_at(batch)?;
    portfolio
        .value_at(decision)
        .map_err(|e| format!("invalid portfolio: {e:?}"))?;
    if portfolio.balances.len() != 1
        || !portfolio.balances[0]
            .positions
            .iter()
            .any(|a| a.instrument == p.key)
    {
        return Err("history requires the primary asset and one currency".into());
    }
    let journal = db.journal(p, batch)?;
    let records: Vec<_> = journal
        .iter()
        .filter_map(|r| r.fact.as_ref().map(|f| (r, f)))
        .collect();
    if records.is_empty() || records.len() > 10_000 {
        return Err("need 1..10000 mature episodes".into());
    }
    let current = db.calendar_at(&p.key, batch)?;
    let calendar = &current.data;
    let first = calendar.partition_point(|w| w.start < decision);
    let next = calendar
        .get(first..first + HORIZON)
        .ok_or("missing forecast calendar")?;
    for pos in &portfolio.balances[0].positions {
        if pos.instrument != p.key {
            let other = db.calendar_at(&pos.instrument, batch)?;
            let first = other.data.partition_point(|w| w.start < decision);
            if !other.data[first..]
                .iter()
                .take(HORIZON)
                .map(|w| (w.start, w.end))
                .eq(next.iter().map(|w| (w.start, w.end)))
            {
                return Err("incompatible forecast calendar".into());
            }
        }
    }
    let count = records.len();
    let mut cases = Vec::with_capacity(count);
    for (i, (r, f)) in records.into_iter().enumerate() {
        if r.due() > f.known || f.known > decision || f.batch > batch {
            return Err("incompatible fact".into());
        }
        let mut points: Vec<_> = next
            .iter()
            .map(|w| Point {
                at: w.end,
                marks: BTreeMap::new(),
                fx_ppm: BTreeMap::new(),
            })
            .collect();
        for pos in &portfolio.balances[0].positions {
            let v = db
                .tail(&pos.instrument, f.batch, Some(r.due()), HORIZON)?
                .ok_or("missing historical series")?;
            if v.series.adjustment != Adjustment::Raw
                || v.series.instrument != pos.instrument
                || v.series.currency != portfolio.base
                || v.series.source != "SIM"
                || v.series.period_seconds != 300
                || v.slots.len() != HORIZON
            {
                return Err("incompatible historical series".into());
            }
            let anchor = v.slots[0]
                .adjusted
                .as_ref()
                .ok_or("missing historical open")?
                .open;
            let unit = pos.price_minor.ok_or("missing portfolio price")?;
            for ((pt, slot), w) in points.iter_mut().zip(v.slots).zip(&r.windows) {
                let bar = slot.adjusted.ok_or("incomplete historical episode")?;
                if anchor <= 0
                    || bar.close <= 0
                    || slot.window.start != w.start
                    || slot.window.end != w.end
                    || slot
                        .observation
                        .is_none_or(|o| o.confirmed.is_none() || o.received > f.known)
                {
                    return Err("incompatible historical window".into());
                }
                let price_minor =
                    money(i128::from(unit) * i128::from(bar.close), i128::from(anchor))
                        .map_err(|_| "price overflow")?;
                if price_minor == 0 {
                    return Err("price below portfolio precision".into());
                }
                pt.marks.insert(
                    pos.instrument.clone(),
                    Mark {
                        price_minor,
                        income_minor: 0,
                    },
                );
            }
        }
        cases.push(Weighted {
            weight_bps: (10_000 / count + usize::from(i < 10_000 % count)) as u16,
            path: Path { decision, points },
            origin: Some(Origin {
                batch,
                contact_batch: r.batch,
                fact_batch: f.batch,
                portfolio_revision: portfolio.revision,
            }),
        });
    }
    Ok(cases)
}
