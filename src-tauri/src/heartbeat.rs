//! LFO heartbeat.
//!
//! The image LFOs are driven by `requestAnimationFrame` in the webview. When
//! the window is hidden (Cmd+H) or minimized, WebKit may suspend that clock:
//! the page keeps running, but no frame callback fires, so an LFO that drives
//! a *playing* synth (hue shift, channel volume, or the image itself) would
//! freeze the sound even though the engine is still playing.
//!
//! A Tauri event, on the other hand, is an `evaluateJavaScript` call executed
//! in the page: it does not depend on the animation clock. This module runs a
//! small thread that emits `lfo-tick` at a fixed rate, started only while the
//! frontend is hidden *and* the transport is active (see image/lfo.js). It is
//! the page's clock of last resort; when the page is fully frozen by the OS,
//! nothing can execute and the modulation resumes when the window comes back.
//!
//! The thread follows the metronome's lifecycle pattern: one running
//! generation at a time, a `RunningGuard` releasing the flag on exit, and a
//! handle joined by the stop path so a start never overlaps the previous
//! thread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::error::{err, AppError};
use crate::locks::MutexExt;

/// Emission rate: the visible modulation runs at 30 fps (see
/// `RENDER_INTERVAL` in image/lfo.js), and the fallback clock keeps the same
/// cadence so a modulation never changes speed when the window is hidden.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(33);

/// State of the fallback clock (managed by the app).
#[derive(Default)]
pub struct HeartbeatState {
    /// True while a heartbeat thread should emit.
    running: Arc<AtomicBool>,
    /// Incremented by every start and every stop: a thread keeps emitting
    /// only while the generation it was spawned with is current.
    generation: Arc<AtomicU64>,
    /// Handle of the last spawned thread, with its generation: the stop path
    /// joins it, so an immediate restart cannot leave two ticking.
    handle: Mutex<Option<(u64, JoinHandle<()>)>>,
}

impl HeartbeatState {
    /// Starts or stops the heartbeat. Idempotent: the frontend calls it on
    /// every visibility / transport transition.
    pub fn set_enabled(&self, app: &AppHandle, enabled: bool) {
        if enabled == self.running.load(Ordering::Acquire) {
            return;
        }
        if enabled {
            self.start(app);
        } else {
            self.stop();
        }
    }

    fn start(&self, app: &AppHandle) {
        let mine = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.running.store(true, Ordering::Release);

        let running = Arc::clone(&self.running);
        let generation = Arc::clone(&self.generation);
        let emitter = app.clone();
        let spawned = thread::Builder::new()
            .name("wysiwyl-heartbeat".into())
            .spawn(move || {
                let _guard = RunningGuard {
                    running: running.clone(),
                    generation: generation.clone(),
                    mine,
                };
                run_heartbeat(&running, &generation, mine, HEARTBEAT_INTERVAL, || {
                    let _ = emitter.emit("lfo-tick", ());
                });
            });

        match spawned {
            Ok(handle) => *self.handle.lock_safe() = Some((mine, handle)),
            // No thread: release the flag so a later start can retry.
            Err(_) => self.running.store(false, Ordering::Release),
        }
    }

    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.running.store(false, Ordering::Release);
        if let Some((_, handle)) = self.handle.lock_safe().take() {
            let _ = handle.join();
        }
    }
}

/// Releases the running flag when the thread exits on its own (a panic in the
/// emit path), unless a newer generation already owns it.
struct RunningGuard {
    running: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    mine: u64,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if self.generation.load(Ordering::Acquire) == self.mine {
            self.running.store(false, Ordering::Release);
        }
    }
}

/// Ticks once per interval while `mine` is the current generation and the
/// heartbeat is running. Factored out of the thread so it is unit-testable
/// without an `AppHandle`.
fn run_heartbeat(
    running: &AtomicBool,
    generation: &AtomicU64,
    mine: u64,
    interval: Duration,
    mut tick: impl FnMut(),
) {
    while running.load(Ordering::Acquire) && generation.load(Ordering::Acquire) == mine {
        thread::sleep(interval);
        if !running.load(Ordering::Acquire) || generation.load(Ordering::Acquire) != mine {
            break;
        }
        tick();
    }
}

/// Starts or stops the hidden-window LFO clock (see the module documentation).
/// Async + blocking pool: the stop path joins the thread (up to one interval),
/// which must never hold the app's main thread.
#[tauri::command]
pub async fn set_lfo_heartbeat(app: AppHandle, enabled: bool) -> Result<(), AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<HeartbeatState>().set_enabled(&app, enabled);
    })
    .await
    .map_err(|e| err("processing_failed").with_param("details", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// The loop emits once per interval and stops as soon as the flag drops.
    #[test]
    fn heartbeat_ticks_until_stopped() {
        let running = Arc::new(AtomicBool::new(true));
        let generation = Arc::new(AtomicU64::new(1));
        let ticks = Arc::new(AtomicUsize::new(0));

        let worker = {
            let running = Arc::clone(&running);
            let generation = Arc::clone(&generation);
            let ticks = Arc::clone(&ticks);
            thread::spawn(move || {
                run_heartbeat(&running, &generation, 1, Duration::from_millis(1), || {
                    ticks.fetch_add(1, Ordering::Relaxed);
                });
            })
        };

        // Let a handful of ticks through, then stop.
        for _ in 0..200 {
            if ticks.load(Ordering::Relaxed) >= 3 {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        running.store(false, Ordering::Release);
        worker.join().unwrap();
        let after_stop = ticks.load(Ordering::Relaxed);
        assert!(after_stop >= 3, "expected several ticks, got {after_stop}");
        thread::sleep(Duration::from_millis(20));
        assert_eq!(
            ticks.load(Ordering::Relaxed),
            after_stop,
            "ticks after the stop"
        );
    }

    /// A newer generation takes ownership: the previous loop exits by itself.
    #[test]
    fn a_new_generation_stops_the_previous_loop() {
        let running = Arc::new(AtomicBool::new(true));
        let generation = Arc::new(AtomicU64::new(1));
        let ticks = Arc::new(AtomicUsize::new(0));

        let worker = {
            let running = Arc::clone(&running);
            let generation = Arc::clone(&generation);
            let ticks = Arc::clone(&ticks);
            thread::spawn(move || {
                run_heartbeat(&running, &generation, 1, Duration::from_millis(1), || {
                    ticks.fetch_add(1, Ordering::Relaxed);
                });
            })
        };

        for _ in 0..200 {
            if ticks.load(Ordering::Relaxed) >= 2 {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        generation.fetch_add(1, Ordering::AcqRel);
        worker.join().unwrap();
        let after = ticks.load(Ordering::Relaxed);
        thread::sleep(Duration::from_millis(20));
        assert_eq!(
            ticks.load(Ordering::Relaxed),
            after,
            "ticks after the generation change"
        );
    }
}
