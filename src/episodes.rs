//! Один подход к зоне — одна попытка. Цена уровня и допуск хранятся
//! в 10⁻¹² валюты, цены свечей и расстояния настройки — в 10⁻⁶.
use crate::{
    analysis::{first_boundary, Bar, Boundary, Reaction},
    bands::Band,
    frames::Closed,
    geometry::{Pivot, Structure, Wedge},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const SCALE: i128 = 1_000_000;
fn price(x: i64) -> i128 {
    i128::from(x) * SCALE
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Manual {
    pub id: String,
    pub revision: u32,
    pub entered: i64,
    pub low: i64,
    pub high: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub version: u64,
    pub periods: Vec<u32>,
    pub tolerance: i64,
    pub manual: Vec<Manual>,
    /// Включить зоны последних максимума, минимума и семи уровней R04.
    pub automatic: bool,
    pub horizon: u16,
    pub upper: i64,
    pub lower: i64,
    pub flat_bps: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            periods: vec![9, 21, 50, 100, 200],
            tolerance: 1,
            manual: vec![],
            automatic: true,
            horizon: 12,
            upper: 10,
            lower: 10,
            flat_bps: 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Origin {
    Manual(Manual),
    Ema {
        period: u32,
        known: i64,
        value: i128,
    },
    Historical(Pivot),
    Fibonacci {
        anchors: [Pivot; 2],
        ratio: u16,
    },
}

impl Origin {
    fn same_level(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Ema { period: a, .. }, Self::Ema { period: b, .. }) => a == b,
            _ => self == other,
        }
    }

    pub fn known(&self) -> i64 {
        match self {
            Self::Manual(m) => m.entered,
            Self::Historical(p) => p.known,
            Self::Ema { known, .. } => *known,
            Self::Fibonacci { anchors, .. } => anchors[0].known.max(anchors[1].known),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Role {
    Support,
    Resistance,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Direction {
    Pending,
    Up,
    Down,
    Flat,
    UndefinedBase,
}

/// Сценарии относятся к одному наблюдению, вероятности им не назначены.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Hypothesis {
    Hold(Role),
    Break(Role),
    WedgeUp,
    WedgeDown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub bounds: [i128; 2],
    pub origins: Vec<Origin>,
}

impl Zone {
    /// Возраст основной опоры с момента доступности, секунды UTC.
    pub fn age_at(&self, at: i64) -> Option<i64> {
        at.checked_sub(self.origins.first()?.known())
            .filter(|age| *age >= 0)
    }

    fn outside(&self, b: Bar) -> Option<Role> {
        if price(b.low) > self.bounds[1] {
            Some(Role::Support)
        } else if price(b.high) < self.bounds[0] {
            Some(Role::Resistance)
        } else {
            None
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.bounds[0] <= other.bounds[1] && self.bounds[1] >= other.bounds[0]
    }

    fn shares_origin(&self, other: &Self) -> bool {
        self.origins
            .iter()
            .any(|a| other.origins.iter().any(|b| a.same_level(b)))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub zone: Zone,
    pub role: Role,
    pub wedge: Option<Wedge>,
    pub wedge_exit: Option<crate::geometry::Exit>,
    pub contact: Closed,
    pub reaction: Reaction,
    pub reaction_known: Option<i64>,
    pub pierced: bool,
    pub returned: bool,
    pub crossings: u16,
    pub inside: u16,
    pub entry: Option<i64>,
    /// Если true, открытие произошло до получения данных контакта.
    pub retrospective: bool,
    pub path: Boundary,
    pub path_known: Option<i64>,
    pub direction: Direction,
    pub known: i64,
    pub elapsed: u16,
    previous_break: bool,
    side: Option<Role>,
}

impl Attempt {
    pub fn hypotheses(&self) -> Vec<Hypothesis> {
        let mut h = vec![Hypothesis::Hold(self.role), Hypothesis::Break(self.role)];
        if self.wedge.is_some() {
            h.extend([Hypothesis::WedgeUp, Hypothesis::WedgeDown]);
        }
        h
    }

    pub fn oscillating(&self) -> bool {
        self.crossings >= 2
    }

    fn start(zone: Zone, role: Role, wedge: Option<Wedge>, contact: Closed) -> Self {
        Self {
            zone,
            role,
            wedge,
            wedge_exit: None,
            contact,
            reaction: Reaction::Pending,
            reaction_known: None,
            pierced: false,
            returned: false,
            crossings: 0,
            inside: 0,
            entry: None,
            retrospective: false,
            path: Boundary::Pending,
            path_known: None,
            direction: Direction::Pending,
            known: contact.known,
            elapsed: 0,
            previous_break: false,
            side: Some(role),
        }
    }

    /// Продолжение замороженной попытки одной закрытой свечой.
    pub(crate) fn advance(&mut self, c: Closed, cfg: &Settings) {
        self.elapsed += 1;
        self.observe(c, cfg);
    }

    fn observe(&mut self, c: Closed, cfg: &Settings) {
        let b = c.bar;
        self.known = c.known;
        if let Some(wedge) = self.wedge.filter(|_| self.wedge_exit.is_none()) {
            if let Some(direction) = wedge.section(c.end).and_then(|s| s.outside(b.close)) {
                self.wedge_exit = Some(crate::geometry::Exit {
                    wedge,
                    direction,
                    closed: c.end,
                    known: c.known,
                });
            }
        }
        let [lo, hi] = self.zone.bounds;
        let close = price(b.close);
        let side = if close > hi {
            Some(Role::Support)
        } else if close < lo {
            Some(Role::Resistance)
        } else {
            None
        };
        // Мёртвая зона не сбрасывает последнюю сторону. Касание границы внутри.
        if self.elapsed < cfg.horizon {
            if let Some(next) = side {
                if self.side != Some(next) {
                    self.crossings += 1;
                }
                self.side = side;
            } else {
                self.inside += 1;
            }
            if self.reaction == Reaction::Pending {
                self.pierced |= match self.role {
                    Role::Support => price(b.low) < lo,
                    Role::Resistance => price(b.high) > hi,
                };
                let beyond = side.is_some() && side != Some(self.role);
                self.returned |= self.pierced && !beyond;
                self.reaction = Reaction::classify(
                    side == Some(self.role),
                    beyond && self.previous_break,
                    self.elapsed + 1 == cfg.horizon,
                );
                if self.reaction != Reaction::Pending {
                    self.reaction_known = Some(c.known);
                }
                self.previous_break = beyond;
            }
        }
        // Условный вход при воспроизведении. Диапазон контактной свечи исключён.
        if c.end != self.contact.end {
            if self.entry.is_none() {
                self.retrospective = self.contact.known > b.ts;
            }
            let entry = *self.entry.get_or_insert(b.open);
            if self.path == Boundary::Pending {
                self.path = first_boundary(b, entry, cfg.upper, cfg.lower);
                if self.path == Boundary::Pending && self.elapsed == cfg.horizon {
                    self.path = Boundary::Timeout;
                }
                if self.path != Boundary::Pending {
                    self.path_known = Some(c.known);
                }
            }
            if self.elapsed == cfg.horizon {
                let delta = (i128::from(b.close) - i128::from(entry)) * 10_000;
                let limit = i128::from(entry).abs() * i128::from(cfg.flat_bps);
                self.direction = if entry <= 0 {
                    Direction::UndefinedBase
                } else if delta > limit {
                    Direction::Up
                } else if delta < -limit {
                    Direction::Down
                } else {
                    Direction::Flat
                };
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub zone: Zone,
    pub contacts: u64,
    pub gaps: u64,
    pub role_changes: u64,
    pub last: Option<Attempt>,
    armed: Option<Role>,
    last_role: Option<Role>,
}

impl Track {
    fn new(zone: Zone) -> Self {
        Self {
            zone,
            contacts: 0,
            gaps: 0,
            role_changes: 0,
            last: None,
            armed: None,
            last_role: None,
        }
    }

    pub fn active(&self) -> bool {
        self.last
            .as_ref()
            .is_some_and(|x| x.direction == Direction::Pending)
    }

    fn step(&mut self, c: Closed, cfg: &Settings, structure: &Structure) {
        if let Some(ep) = self
            .last
            .as_mut()
            .filter(|x| x.direction == Direction::Pending)
        {
            ep.advance(c, cfg);
            return;
        }
        let side = self.zone.outside(c.bar);
        let armed = std::mem::replace(&mut self.armed, side);
        let Some(role) = armed else { return };
        if let Some(now) = side {
            // Для движущейся EMA смена стороны может быть вызвана сдвигом
            // полосы. При разрыве обе свечи целиком по разные стороны одной зоны.
            if now != role && structure.last_bar().and_then(|b| self.zone.outside(b)) == Some(role)
            {
                self.gaps += 1;
            }
            return;
        }
        self.contacts += 1;
        if self.last_role.replace(role).is_some_and(|r| r != role) {
            self.role_changes += 1;
        }
        let mut ep = Attempt::start(
            self.zone.clone(),
            role,
            structure
                .wedge()
                .copied()
                .filter(|w| w.section(c.end).is_some()),
            c,
        );
        ep.observe(c, cfg);
        self.last = Some(ep);
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Study {
    pub structure: Structure,
    pub bands: Vec<Band>,
    pub tracks: Vec<Track>,
    pub bars: u64,
    pub known: Option<i64>,
    pub closed: Option<i64>,
    pub contacts: u64,
    pub gaps: u64,
}

impl Study {
    pub(crate) fn new(cfg: &Settings) -> Result<Self, String> {
        if cfg.version == 0
            || cfg.tolerance < 0
            || cfg.horizon == 0
            || cfg.upper <= 0
            || cfg.lower <= 0
        {
            return Err("invalid study parameters".into());
        }
        let mut manual = BTreeMap::new();
        for m in &cfg.manual {
            if m.id.trim().is_empty()
                || m.revision == 0
                || m.entered < 0
                || m.low > m.high
                || manual
                    .insert(&m.id, m)
                    .is_some_and(|p| p.revision >= m.revision || p.entered > m.entered)
            {
                return Err("invalid or unordered manual level".into());
            }
        }
        let mut bands = Vec::new();
        for &period in &cfg.periods {
            if bands.iter().any(|b: &Band| b.period() == period) {
                return Err("duplicate period".into());
            }
            bands.push(Band::new(period, cfg.tolerance)?);
        }
        Ok(Self {
            structure: Structure::default(),
            bands,
            tracks: vec![],
            bars: 0,
            known: None,
            closed: None,
            contacts: 0,
            gaps: 0,
        })
    }

    fn zones(&self, cfg: &Settings, start: i64) -> Vec<Zone> {
        let mut manual = BTreeMap::new();
        for m in &cfg.manual {
            if m.entered <= start {
                manual.insert(&m.id, m);
            }
        }
        let mut zones = Vec::<Zone>::new();
        // Приоритет границ: ручные, исторические, EMA, R04. Пересечение
        // добавляет признак, но не расширяет полосу и не даёт второй попытки.
        let mut add = |bounds: [i128; 2], origin: Origin| {
            let z = Zone {
                bounds,
                origins: vec![origin],
            };
            // Отсеиваем занятый репер до объединения. Иначе сдвиг EMA
            // к другой зоне исключит и эту независимую попытку.
            if self
                .tracks
                .iter()
                .any(|t| t.zone.overlaps(&z) || t.zone.shares_origin(&z))
            {
                return;
            }
            if let Some(existing) = zones.iter_mut().find(|other| other.overlaps(&z)) {
                existing.origins.extend(z.origins);
            } else {
                zones.push(z);
            }
        };
        for m in manual.values() {
            add([price(m.low), price(m.high)], Origin::Manual((*m).clone()));
        }
        let mut around =
            |p: i128, origin| add([p - price(cfg.tolerance), p + price(cfg.tolerance)], origin);
        if cfg.automatic {
            for p in self.structure.pivots().rev().take(2) {
                around(price(p.price), Origin::Historical(p));
            }
        }
        for band in &self.bands {
            if let (Some(value), Some(known)) = (band.value(), band.known()) {
                around(
                    value,
                    Origin::Ema {
                        period: band.period(),
                        value,
                        known,
                    },
                );
            }
        }
        if cfg.automatic {
            if let Some(fib) = self.structure.fibonacci() {
                for (ratio, level) in crate::geometry::RATIOS.into_iter().zip(fib.levels) {
                    around(
                        level * 1000,
                        Origin::Fibonacci {
                            anchors: fib.anchors,
                            ratio: ratio as u16,
                        },
                    );
                }
            }
        }
        zones
    }

    pub(crate) fn push(&mut self, mut c: Closed, cfg: &Settings) -> Result<(), String> {
        c.known = c.known.max(self.known.unwrap_or(0));
        let mut old = std::mem::take(&mut self.tracks);
        for track in old.extract_if(.., |t| t.active()) {
            self.tracks.push(track);
        }
        for zone in self.zones(cfg, c.bar.ts) {
            let t = if let Some(i) = old
                .iter()
                .position(|t| t.zone.origins[0].same_level(&zone.origins[0]))
            {
                let mut existing = old.swap_remove(i);
                existing.zone = zone;
                existing
            } else {
                Track::new(zone)
            };
            self.tracks.push(t);
        }
        for t in &mut self.tracks {
            let (contacts, gaps) = (t.contacts, t.gaps);
            t.step(c, cfg, &self.structure);
            self.contacts += t.contacts - contacts;
            self.gaps += t.gaps - gaps;
        }
        // Опоры и EMA текущей свечи доступны только для следующего контакта.
        self.structure.push(c)?;
        for band in &mut self.bands {
            band.push(c)?;
        }
        self.bars += 1;
        self.known = Some(c.known);
        self.closed = Some(c.end);
        Ok(())
    }
}
