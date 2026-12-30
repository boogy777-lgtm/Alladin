use alladin::{
    archive::market::*,
    frames::Frame,
    plan::{Node, Plan},
};

pub const DAY: i64 = 86_400;
pub const COUNT: usize = 43;
pub const KEY: &str = "SIM.M5";

pub fn source(days: i64) -> (Series, Calendar, Vec<Revision<Candle>>, Plan) {
    let series = Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: KEY.into(),
        mode: "REG".into(),
        period_seconds: 300,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    };
    let calendar = Calendar {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: (0..days)
            .flat_map(|d| (0..COUNT as i64).map(move |i| d * DAY + i * 300))
            .map(|start| Window {
                start,
                end: start + 300,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    };
    let rows = calendar
        .data
        .iter()
        .map(|w| Revision {
            rev: 1,
            confirmed: Some(w.end),
            received: w.end,
            data: Candle {
                start: w.start,
                end: w.end,
                quote: Some(Quote {
                    ohlc: [100_000_000 + w.start; 4],
                    volume: 1,
                }),
            },
        })
        .collect();
    let plan = Plan {
        version: 1,
        nodes: vec![
            Node::Bars {
                id: "m5".into(),
                key: KEY.into(),
                currency: "RUB".into(),
                frame: Frame::Native,
            },
            Node::Ema {
                id: "ema200".into(),
                input: "m5".into(),
                period: 200,
                currency: "RUB".into(),
            },
        ],
    };
    (series, calendar, rows, plan)
}
