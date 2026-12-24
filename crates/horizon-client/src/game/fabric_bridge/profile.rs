use std::{cell::RefCell, collections::BTreeMap, sync::OnceLock, time::{Duration, Instant}};

#[derive(Default)]
struct Stats {
    start: Option<Instant>,
    last_frame: Option<Instant>,
    spans: BTreeMap<&'static str, (u64, Duration, Duration)>,
    counts: BTreeMap<&'static str, u64>,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("HFC_PROFILE_FRAME").is_some())
}

pub(in super::super) fn count(name: &'static str, value: u64) {
    if enabled() {
        STATS.with_borrow_mut(|s| *s.counts.entry(name).or_default() += value);
    }
}

fn record(s: &mut Stats, name: &'static str, elapsed: Duration) {
    let (n, sum, max) = s.spans.entry(name).or_default();
    *n += 1;
    *sum += elapsed;
    *max = (*max).max(elapsed);
}

pub(in super::super) struct Span(Option<(&'static str, Instant)>);

pub(in super::super) fn span(name: &'static str) -> Span {
    if !enabled() {
        return Span(None);
    }
    let now = Instant::now();
    if name == "frame" {
        STATS.with_borrow_mut(|s| {
            if let Some(last) = s.last_frame.replace(now) {
                record(s, "frame_interval", now.duration_since(last));
            }
            s.start.get_or_insert(now);
        });
    }
    Span(Some((name, now)))
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some((name, start)) = self.0 else { return; };
        STATS.with_borrow_mut(|s| {
            record(s, name, start.elapsed());
            if name == "frame" && s.start.is_some_and(|t| t.elapsed() >= Duration::from_secs(2)) {
                let spans = std::mem::take(&mut s.spans);
                let counts = std::mem::take(&mut s.counts);
                s.start = Some(Instant::now());
                let parts: Vec<_> = spans.into_iter().map(|(name, (n, sum, max))|
                    format!("{name}:n={n},avg={:.2}ms,max={:.2}ms", sum.as_secs_f64()*1000.0/n as f64, max.as_secs_f64()*1000.0)
                ).collect();
                eprintln!("HFC frame profile: {} counters={counts:?}", parts.join(" "));
            }
        });
    }
}
