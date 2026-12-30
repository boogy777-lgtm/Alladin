use alladin::{analysis::Bar, frames::Closed, geometry::*};

const STEP: i64 = 300;
const FALLING: [i64; 6] = [115, 120, 100, 114, 98, 102];

fn flat(i: i64, p: i64) -> Closed {
    Closed {
        bar: Bar {
            ts: i * STEP,
            open: p,
            high: p,
            low: p,
            close: p,
        },
        end: (i + 1) * STEP,
        known: (i + 1) * STEP,
    }
}

fn history(prices: &[i64]) -> Structure {
    let mut s = Structure::default();
    for (i, &price) in prices.iter().enumerate() {
        s.push(flat(i as i64, price)).unwrap();
    }
    s
}

fn equal(Ratio(n, d): Ratio, num: i128, den: i128) {
    assert!(d > 0);
    assert_eq!(n * den, num * d);
}

#[test]
fn pivot_waits_for_both_confirmation_and_delivery() {
    let mut state = history(&[115, 120]);
    assert!(state.pivot().is_none());
    let mut right = flat(2, 100);
    right.known = 2700;
    state.push(right).unwrap();
    let p = state.pivot().unwrap();
    assert_eq!((p.kind, p.price, p.ts, p.end), (Kind::High, 120, 300, 600));
    assert_eq!((p.confirmed, p.known), (900, 2700));
    assert!(state.fibonacci().is_none());
    state.push(flat(3, 114)).unwrap();
    assert_eq!(state.pivot().unwrap().known, 2700);
    assert_eq!(state.fibonacci().unwrap().known, 2700);
    assert_eq!(state.price().unwrap().known, 2700);
    assert!(history(&[1, 2, 2, 1]).pivot().is_none());
    let mut outer = history(&[10]);
    let mut both = flat(1, 10);
    both.bar.high = 12;
    both.bar.low = 8;
    outer.push(both).unwrap();
    outer.push(flat(2, 11)).unwrap();
    assert!(outer.pivot().is_none());
}

#[test]
fn price_structure_and_breach_use_the_previous_levels() {
    let mut s = history(&[105, 110, 108]);
    let mut bar = flat(3, 111);
    bar.bar.open = 109;
    bar.bar.low = 105;
    bar.bar.high = 113;
    s.push(bar).unwrap();
    let price = s.price().unwrap();
    assert_eq!((price.body, price.range), (2, 8));
    assert_eq!((price.high_change, price.low_change), (Some(5), Some(-3)));
    assert_eq!(price.breach, Some(Kind::High));
    s.push(flat(4, 112)).unwrap();
    assert_eq!(s.price().unwrap().breach, None);
    assert_eq!(
        history(&[105, 100, 108, 99]).price().unwrap().breach,
        Some(Kind::Low)
    );
}

#[test]
fn directed_retracements_and_extensions_are_exact() {
    let down = history(&[115, 120, 100, 114]).fibonacci().unwrap();
    assert_eq!(down.direction, Direction::Down);
    assert_eq!(down.anchors.map(|p| p.price), [120, 100]);
    assert_eq!(
        down.levels,
        [104720, 107640, 110000, 112360, 115720, 94560, 87640]
    );
    let up = history(&[105, 100, 120, 106]).fibonacci().unwrap();
    assert_eq!(up.direction, Direction::Up);
    assert_eq!(
        up.levels,
        [115280, 112360, 110000, 107640, 104280, 125440, 132360]
    );
    let extreme = history(&[0, i64::MIN, i64::MAX, 0]).fibonacci().unwrap();
    assert_eq!(extreme.levels[2], -500);
}

#[test]
fn descending_wedge_uses_only_four_confirmed_anchors() {
    let mut s = history(&FALLING[..5]);
    assert!(s.wedge().is_none());
    s.push(flat(5, 102)).unwrap();
    let w = *s.wedge().unwrap();
    assert_eq!(w.upper.map(|p| p.price), [120, 114]);
    assert_eq!(w.lower.map(|p| p.price), [100, 98]);
    assert_eq!((w.confirmed, w.known), (1800, 1800));
    assert!(w.section(1799).is_none());
    let [upper, lower] = w.slopes();
    equal(upper, -3, 300);
    equal(lower, -1, 300);
    let at = w.section(1800).unwrap();
    equal(at.upper, 108, 1);
    equal(at.lower, 97, 1);
    equal(at.width, 11, 1);
    equal(at.relative_width, 11, 19);
    equal(at.seconds_to_apex, 1650, 1);
    assert!(w.section(3450).is_none());
    s.push(flat(6, 105)).unwrap(); // точное равенство на верхней прямой
    assert!(s.last_exit().is_none());
    s.push(flat(7, 106)).unwrap();
    let first = *s.last_exit().unwrap();
    assert_eq!(
        (first.direction, first.closed, first.wedge),
        (Direction::Up, 2400, w)
    );
    s.push(flat(8, 90)).unwrap();
    assert_eq!(s.last_exit(), Some(&first));
    assert_eq!(w.section(1800).unwrap(), at);
}

#[test]
fn mirrors_and_rejects_nonconverging_or_expired_lines() {
    for sign in [1, -1] {
        let mut s = history(&FALLING.map(|p| sign * p));
        let w = *s.wedge().unwrap();
        let mut out = flat(6, sign * 95);
        out.known += 19;
        s.push(out).unwrap();
        let exit = s.last_exit().unwrap();
        assert_eq!(exit.wedge, w);
        assert_eq!(exit.known, 2119);
        assert_eq!(
            exit.direction,
            if sign == 1 {
                Direction::Down
            } else {
                Direction::Up
            }
        );
    }
    for reject in [
        [115, 120, 100, 118, 98, 102],  // параллельны
        [115, 120, 100, 119, 98, 102],  // расширение
        [115, 120, 100, 114, 101, 102], // разные знаки
        [115, 120, 100, 105, 98, 102],  // пересечение до подтверждения
        [115, 120, 100, 114, 98, 109],  // на момент построения закрытие снаружи
    ] {
        assert!(history(&reject).wedge().is_none());
    }
}

#[test]
fn checkpoint_future_and_correction_are_independent() {
    let bars = [
        115, 120, 100, 114, 98, 102, 105, 106, 90, 120, 91, 112, 92, 104,
    ];
    for at in 0..=bars.len() {
        let frozen = history(&bars[..at]);
        let saved = serde_json::to_vec(&frozen).unwrap();
        for change in [0, 20] {
            let mut amended = bars;
            if at < amended.len() {
                amended[at] += change;
            }
            let mut resumed: Structure = serde_json::from_slice(&saved).unwrap();
            for (i, &p) in amended.iter().enumerate().skip(at) {
                resumed.push(flat(i as i64, p)).unwrap();
            }
            assert_eq!(resumed, history(&amended));
            assert_eq!(frozen, history(&amended[..at]));
        }
    }
}

#[test]
fn rejected_inputs_leave_active_geometry_unchanged() {
    let mut s = history(&FALLING);
    let saved = s.clone();
    let mut bad = flat(6, 106);
    bad.known -= 1;
    let mut wrong = flat(6, 96);
    wrong.bar.low += 1;
    for invalid in [bad, wrong, flat(5, 0), flat(-1, 0)] {
        assert!(s.push(invalid).is_err());
        assert_eq!(s, saved);
    }
}
