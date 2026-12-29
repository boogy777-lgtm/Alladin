use alladin::analysis::{Bar, Report};
use std::time::{Duration, Instant};

fn scan(states: &mut [Report], bars: &[Bar]) -> Result<Duration, String> {
    let start = Instant::now();
    for row in bars.chunks_exact(states.len()) {
        for (state, &bar) in states.iter_mut().zip(row) {
            state.push(bar)?;
        }
    }
    Ok(start.elapsed())
}

fn main() -> Result<(), String> {
    let usage = "scan [bars_per_series tail_per_series series] (see docs/BENCHMARK.md)";
    let args = std::env::args()
        .skip(1)
        .map(|s| s.parse::<usize>().map_err(|_| usage))
        .collect::<Result<Vec<_>, _>>()?;
    let (n, tail, series) = match args[..] {
        [] => (20_000, 100, 9),
        [n, tail, series] => (n, tail, series),
        _ => return Err(usage.into()),
    };
    if !(1..=128).contains(&series)
        || !(201..=1_000_000 / series).contains(&n)
        || tail == 0
        || tail > n - 200
    {
        return Err(usage.into());
    }
    let bars: Vec<_> = (0..n * series)
        .map(|i| {
            let t = (i / series) as i64;
            let k = (i % series) as i64;
            let p = 10_000 + 17 * k + ((t + 7 * k) % 100 - 50).abs();
            Bar {
                ts: t * 300,
                open: p,
                high: p + 2,
                low: p - 2,
                close: p,
            }
        })
        .collect();
    let (prefix, suffix) = bars.split_at((n - tail) * series);
    let mut saved = vec![Report::default(); series];
    scan(&mut saved, prefix)?;
    let bytes = serde_json::to_vec(&saved).map_err(|e| e.to_string())?;
    let mut times = [[Duration::ZERO; 9]; 4];
    for run in 0..9 {
        let mut full = vec![Report::default(); series];
        times[0][run] = scan(&mut full, &bars)?;
        let start = Instant::now();
        let mut resumed: Vec<Report> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        times[1][run] = start.elapsed();
        if resumed != saved {
            return Err("checkpoint mismatch".into());
        }
        times[2][run] = scan(&mut resumed, suffix)?;
        times[3][run] = times[1][run] + times[2][run];
        if full != resumed {
            return Err("full and incremental states differ".into());
        }
    }
    println!(
        "series={series} bars={n} tail={tail} checkpoint_bytes={} states_equal=true",
        bytes.len()
    );
    for (name, mut samples) in ["full", "restore_json", "tail", "restore_plus_tail"]
        .into_iter()
        .zip(times)
    {
        samples.sort_unstable();
        println!("{name} median_us={:.3}", samples[4].as_secs_f64() * 1e6);
    }
    Ok(())
}
