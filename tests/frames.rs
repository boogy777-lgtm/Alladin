use alladin::analysis::Bar;
use alladin::archive::market::*;
use alladin::frames::{aggregate, Frame, Partial};

const DAY: i64 = 86_400;
const STEP: i64 = 300;

fn sample(starts: impl IntoIterator<Item = i64>) -> View {
    let series = Series {
        source: "SIM".into(),
        venue: "A".into(),
        instrument: "X".into(),
        mode: "REG".into(),
        period_seconds: STEP,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    };
    let calendar = Calendar {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: starts
            .into_iter()
            .map(|start| Window {
                start,
                end: start + STEP,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    };
    let rows: Vec<_> = calendar
        .data
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let p = 100 + i as i64;
            Revision {
                rev: 1,
                confirmed: Some(w.end),
                received: w.end,
                data: Candle {
                    start: w.start,
                    end: w.end,
                    quote: Some(Quote {
                        ohlc: [p, p + 3, p - 1, p + 1],
                        volume: 1,
                    }),
                },
            }
        })
        .collect();
    let mut market = Market::open(":memory:").unwrap();
    let packet = Packet {
        key: "X",
        series: &series,
        calendar: Some(&calendar),
        observations: &rows,
    };
    let batch = market
        .sync(calendar.data.last().unwrap().end, &[packet])
        .unwrap();
    market.replay("X", batch).unwrap()
}

fn fixed(seconds: i64, anchor: i64, partial: Partial) -> Frame {
    Frame::Fixed {
        seconds,
        anchor,
        partial,
    }
}

#[test]
fn frames_m45_anchor_and_short_session() {
    // 00:00–00:15, 00:15–01:00, 01:00–01:10.
    let mut v = sample((0..14).map(|i| i * STEP));
    v.slots[3].observation.as_mut().unwrap().received = 3700;
    v.calendar.received = 1250;
    let keep = aggregate(&v, fixed(2700, 900, Partial::Keep), 0).unwrap();
    assert_eq!(keep.values.len(), 3);
    assert_eq!(keep.values[0].known, 1250);
    assert_eq!(
        keep.values[1].bar,
        Bar {
            ts: 900,
            open: 103,
            high: 114,
            low: 102,
            close: 112
        }
    );
    assert_eq!((keep.values[1].end, keep.values[1].known), (3600, 3700));
    let drop = aggregate(&v, fixed(2700, 900, Partial::Drop), 0).unwrap();
    assert_eq!(drop.values, keep.values[1..2]);
    assert_eq!(drop.consumed, 14);
}

#[test]
fn frames_restart_keeps_incomplete_group_and_stops_before_gap() {
    let mut v = sample((0..7).map(|i| i * STEP));
    let frame = fixed(900, 0, Partial::Keep);
    let all = aggregate(&v, frame, 0).unwrap();
    let mut early = v.clone();
    early.slots.truncate(5);
    early.decision = 5 * STEP;
    let first = aggregate(&early, frame, 0).unwrap();
    assert_eq!(first.values, all.values[..1]);
    assert_eq!(first.consumed, 3);
    assert_eq!(
        aggregate(&v, frame, first.consumed).unwrap().values,
        all.values[1..]
    );
    v.slots[4].adjusted = None;
    v.slots[4].observation.as_mut().unwrap().data.quote = None;
    let withdrawn = aggregate(&v, frame, 0).unwrap();
    assert_eq!(withdrawn.gap, Some(4 * STEP));
    assert_eq!(withdrawn.values, first.values);
    assert_eq!(withdrawn.consumed, 3);
    v.slots[4].observation = None;
    assert_eq!(aggregate(&v, frame, 0).unwrap(), withdrawn);
}

#[test]
fn frames_day_and_monday_week_follow_scheduled_closes() {
    // 1 и 2 января 1970 года, затем понедельник 5 января.
    let v = sample([0, 3600, DAY, 4 * DAY]);
    let days = aggregate(&v, Frame::Day, 0).unwrap();
    assert_eq!(days.values.len(), 3);
    assert_eq!(days.values[0].end, 3600 + STEP);
    let weeks = aggregate(&v, Frame::Week, 0).unwrap();
    assert_eq!(weeks.values.len(), 2);
    assert_eq!(weeks.values[0].end, DAY + STEP);
    assert_eq!(weeks.values[1].bar.ts, 4 * DAY);
}

#[test]
fn frames_february_in_2000_2024_and_2100() {
    // Начало 28 февраля UTC. В 2100 году нет 29 февраля.
    for (feb28, n) in [(951_696_000, 2), (1_709_078_400, 2), (4_107_456_000, 1)] {
        let v = sample((0..=n).map(|day| feb28 + day * DAY));
        let months = aggregate(&v, Frame::Month, 0).unwrap();
        assert_eq!(months.values.len(), 2);
        assert_eq!(months.values[0].end, feb28 + (n - 1) * DAY + STEP);
        assert_eq!(months.values[1].bar.ts, feb28 + n * DAY);
    }
}

#[test]
fn frames_reject_impossible_grid_and_invalid_cursor() {
    let mut v = sample([0, 300, 600]);
    for seconds in [0, -300, 150, 450] {
        assert!(aggregate(&v, fixed(seconds, 0, Partial::Keep), 0).is_err());
    }
    assert!(aggregate(&v, Frame::Native, 4).is_err());
    assert!(aggregate(&v, fixed(900, 0, Partial::Keep), 1).is_err());
    v.slots.truncate(1);
    v.decision = STEP;
    // Будущее окно 600–900 невозможно разделить по границе 750.
    assert!(aggregate(&v, fixed(900, 750, Partial::Keep), 0).is_err());
}

#[test]
fn rejects_future_slots_and_late_inputs_in_a_public_view() {
    let v = sample([0, 300, 600]);
    for change in 0..5 {
        let mut bad = v.clone();
        let r = bad.slots[0].observation.as_mut().unwrap();
        match change {
            0 => bad.decision = 300,
            1 => bad.calendar.received = 901,
            2 => r.received = 901,
            3 => r.confirmed = Some(901),
            _ => bad.slots[0].adjusted.as_mut().unwrap().ts = 900,
        }
        assert!(aggregate(&bad, Frame::Native, 0).is_err(), "{change}");
    }
}

#[test]
fn rejects_stale_adjustments_and_invalid_windows_in_public_views() {
    let v = sample([0, 300, 600]);
    for change in 0..6 {
        let mut bad = v.clone();
        let previous = bad.slots[0].clone();
        let slot = &mut bad.slots[1];
        match change {
            0 => slot.observation.as_mut().unwrap().data.quote = None,
            1 => slot.adjusted.as_mut().unwrap().close += 1,
            2 => slot.window.tick_micros = 0,
            3 => slot.window.units_per_base = 2,
            4 => slot.observation.as_mut().unwrap().rev = 0,
            _ => *slot = previous,
        }
        bad.calendar.data[1] = slot.window;
        assert!(aggregate(&bad, Frame::Native, 0).is_err(), "{change}");
    }
}
