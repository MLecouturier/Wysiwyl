//! Lightweight CPU / timing instrumentation, for the performance audit only.
//!
//! Everything here is a no-op unless the `profiling` Cargo feature is enabled
//! (`cargo build --profile profiling --features profiling`), in which case a
//! reporter thread prints one line every 5 s:
//!
//! ```text
//! [prof] wakes/s=24 body_avg=38us body_max=210us midi/s=8 send_avg=4us
//!        events/s=8 tick=4 upcoming=4 payload_avg=238B lateness min/avg/p99/max
//! ```
//!
//! It measures what the audit needs and nothing else:
//! - the metronome wake rate, and the duration of a wake's body (everything
//!   between the top of the loop and the last emitted event);
//! - the MIDI send count and duration, and the **lateness** of every Note
//!   On/Off relative to the instant the wake was due (the MIDI jitter the
//!   audit must not degrade);
//! - the UI event count per name, and the serialized payload size (sampled
//!   once per event name: measuring it on every event would double the
//!   serialization work and distort the CPU figure it is meant to explain).
//!
//! Call sites stay compiled in every build: with the feature off every
//! function inlines to nothing, so `cargo clippy -D warnings` checks them and
//! no release build carries any of this.

#[cfg(feature = "profiling")]
mod imp {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// Process start, the origin of the lateness deadline carried across
    /// calls as a plain `u64` (nanoseconds).
    fn start() -> Instant {
        static START: OnceLock<Instant> = OnceLock::new();
        *START.get_or_init(Instant::now)
    }

    fn as_ns(instant: Instant) -> u64 {
        instant.saturating_duration_since(start()).as_nanos() as u64
    }

    fn now_ns() -> u64 {
        as_ns(Instant::now())
    }

    static WAKES: AtomicU64 = AtomicU64::new(0);
    static BODY_NS: AtomicU64 = AtomicU64::new(0);
    static BODY_MAX_NS: AtomicU64 = AtomicU64::new(0);
    static MIDI_SENDS: AtomicU64 = AtomicU64::new(0);
    static MIDI_NS: AtomicU64 = AtomicU64::new(0);
    static MIDI_MAX_NS: AtomicU64 = AtomicU64::new(0);
    static EVENTS: AtomicU64 = AtomicU64::new(0);
    static PAYLOAD_BYTES: AtomicU64 = AtomicU64::new(0);
    static PAYLOAD_SAMPLES: AtomicU64 = AtomicU64::new(0);
    /// Deadline (ns since start) of the wake being executed, or 0 when the
    /// timeline is driven by an external clock (no planned instant then).
    static WAKE_DEADLINE_NS: AtomicU64 = AtomicU64::new(0);

    /// Event counters by name, reset by the reporter.
    fn event_counts() -> &'static Mutex<HashMap<&'static str, u64>> {
        static COUNTS: OnceLock<Mutex<HashMap<&'static str, u64>>> = OnceLock::new();
        COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Event names whose payload size has already been sampled: serializing
    /// every payload would double the cost it is meant to explain.
    fn sampled_names() -> &'static Mutex<std::collections::HashSet<&'static str>> {
        static NAMES: OnceLock<Mutex<std::collections::HashSet<&'static str>>> = OnceLock::new();
        NAMES.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
    }

    /// Note lateness samples of the current window (bounded: enough for a
    /// p99 without growing without limit).
    fn lateness() -> &'static Mutex<Vec<u64>> {
        static SAMPLES: OnceLock<Mutex<Vec<u64>>> = OnceLock::new();
        SAMPLES.get_or_init(|| Mutex::new(Vec::with_capacity(4096)))
    }

    const LATENESS_CAP: usize = 4096;

    /// Starts the 5 s reporter thread. Called once from the app setup.
    pub fn start_reporter() {
        std::thread::Builder::new()
            .name("wysiwyl-profiling".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(5));
                report();
            })
            .ok();
    }

    fn take(counter: &AtomicU64, order: Ordering) -> u64 {
        counter.swap(0, order)
    }

    fn report() {
        let wakes = take(&WAKES, Ordering::Relaxed);
        let body_ns = take(&BODY_NS, Ordering::Relaxed);
        let body_max = take(&BODY_MAX_NS, Ordering::Relaxed);
        let sends = take(&MIDI_SENDS, Ordering::Relaxed);
        let send_ns = take(&MIDI_NS, Ordering::Relaxed);
        let send_max = take(&MIDI_MAX_NS, Ordering::Relaxed);
        let events = take(&EVENTS, Ordering::Relaxed);
        let payload_bytes = take(&PAYLOAD_BYTES, Ordering::Relaxed);
        let payload_samples = take(&PAYLOAD_SAMPLES, Ordering::Relaxed);

        let mut counts: Vec<(String, u64)> = {
            let mut map = event_counts().lock().unwrap_or_else(|e| e.into_inner());
            let out = map.iter().map(|(k, v)| (k.to_string(), *v)).collect();
            map.clear();
            out
        };
        counts.sort();

        let mut samples = {
            let mut s = lateness().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *s)
        };
        samples.sort_unstable();
        let lateness = if samples.is_empty() {
            "n=0".to_string()
        } else {
            let n = samples.len();
            let sum: u64 = samples.iter().sum();
            let p99 = samples[(n * 99 / 100).min(n - 1)];
            format!(
                "n={n} min={}us avg={}us p99={}us max={}us",
                samples[0] / 1000,
                sum / n as u64 / 1000,
                p99 / 1000,
                samples[n - 1] / 1000
            )
        };

        println!(
            "[prof] wakes/s={wakes} body_avg={}us body_max={}us | midi/s={sends} \
             send_avg={}us send_max={}us | events/s={events} payload_avg={}B | lateness {lateness} | per_event {counts:?}",
            body_ns / wakes.max(1) / 1000,
            body_max / 1000,
            send_ns / sends.max(1) / 1000,
            send_max / 1000,
            payload_bytes / payload_samples.max(1),
        );
    }

    /// Marks the start of a wake body.
    pub fn stamp() -> Instant {
        Instant::now()
    }

    /// Records the duration of a wake body.
    pub fn record_body(d: Duration) {
        WAKES.fetch_add(1, Ordering::Relaxed);
        let ns = d.as_nanos() as u64;
        BODY_NS.fetch_add(ns, Ordering::Relaxed);
        BODY_MAX_NS.fetch_max(ns, Ordering::Relaxed);
    }

    /// Publishes the instant the current wake was due; `None` clears it (no
    /// planned timeline: external clock).
    pub fn set_wake_deadline(deadline: Option<Instant>) {
        let ns = deadline.map(as_ns).unwrap_or(0);
        WAKE_DEADLINE_NS.store(ns, Ordering::Relaxed);
    }

    /// Records one MIDI message: its send duration and its lateness against
    /// the wake deadline (0 when the wake had no planned instant).
    pub fn record_midi_send(d: Duration) {
        let ns = d.as_nanos() as u64;
        MIDI_SENDS.fetch_add(1, Ordering::Relaxed);
        MIDI_NS.fetch_add(ns, Ordering::Relaxed);
        MIDI_MAX_NS.fetch_max(ns, Ordering::Relaxed);

        let deadline = WAKE_DEADLINE_NS.load(Ordering::Relaxed);
        if deadline != 0 {
            let now = now_ns();
            let late = now.saturating_sub(deadline);
            let mut s = lateness().lock().unwrap_or_else(|e| e.into_inner());
            if s.len() < LATENESS_CAP {
                s.push(late);
            }
        }
    }

    /// Records one UI event: its name, and — once per name — the serialized
    /// payload size.
    pub fn record_event<T: serde::Serialize>(name: &'static str, payload: &T) {
        EVENTS.fetch_add(1, Ordering::Relaxed);
        {
            let mut map = event_counts().lock().unwrap_or_else(|e| e.into_inner());
            *map.entry(name).or_insert(0) += 1;
        }
        let first = {
            let mut names = sampled_names().lock().unwrap_or_else(|e| e.into_inner());
            names.insert(name)
        };
        if first {
            let bytes = serde_json::to_vec(payload).map(|v| v.len()).unwrap_or(0) as u64;
            PAYLOAD_BYTES.fetch_add(bytes, Ordering::Relaxed);
            PAYLOAD_SAMPLES.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(not(feature = "profiling"))]
mod imp {
    use std::time::{Duration, Instant};

    pub fn start_reporter() {}
    pub fn stamp() -> Instant {
        Instant::now()
    }
    pub fn record_body(_d: Duration) {}
    pub fn set_wake_deadline(_deadline: Option<Instant>) {}
    pub fn record_midi_send(_d: Duration) {}
    pub fn record_event<T>(_name: &'static str, _payload: &T) {}
}

pub use imp::*;
