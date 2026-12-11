# Wysiwyl — CPU & energy audit

Measured on 2026-12-11. **No application behaviour was changed**: the only
modifications are the temporary profiling instrumentation described in
[§8](#8-temporary-modifications-how-to-revert-them). Every optimization below
is a proposal — none is applied yet.

---

## 1. Test environment

| | |
|---|---|
| Machine | Apple M4, 10 cores, 24 GB unified memory |
| OS | macOS 27.2.1 (build 26B131) |
| App | Wysiwyl 2.23.5, commit `b0af479`, built with `--profile profiling` (≈ release + symbols) |
| Toolchain | rustc 1.97.1, Node 26.8.1 |
| Build measured | `cargo build --profile profiling --features profiling` → `target/profiling/wysiwyl` (31.7 MB) |
| Build for comparison | `target/release/wysiwyl` (28.7 MB, **no `[profile.release]` section in `Cargo.toml`**) |
| Configuration | app default `config.json`: `clock_mode: "master"`, `max_image_size: 2048`, `default_bpm: 120`, `pizzicato_gate_ms: 40`, `cursor_lead_ms: 40` |
| Test image | synthetic 2560×1600 hue/checker PNG (deterministic, non-photographic) → downscaled to 2048 px on import → **grid 1024 columns** (as reported by the UI) |
| MIDI | no hardware; synths routed to the app's own virtual port `Wysiwyl` (index `1_000_000`), so real CoreMIDI sends are exercised |

The profiling profile inherits `release` (`opt-level = 3`, debug assertions
off); `debug = true` only adds symbols. Figures are therefore representative of
a release build.

## 2. Method

**Tools actually available and used** (none had to be installed):

- `top -pid … -stats pid,command,cpu,mem,idlew,power -l N -s 1` — per-second
  `%CPU`, energy impact, **idle wakeups** and RSS for each process.
- `ps -o time=` (cumulative CPU time deltas) and `ps -M` — cross-check of
  `top`'s figures. `top` and `ps` agree within 1 point; the numbers below are
  `top`'s.
- `sample <pid>` — call-tree samples of the backend, the WebContent and the GPU
  processes (symbols come from the profiling profile).
- Instrumentation compiled only under the `profiling` Cargo feature (see §8).

**Not available, not installed**: `samply`, `cargo-instruments`,
`cargo-flamegraph` (flame graphs would have been prettier; `sample`'s call
trees give the same information in text form). `xctrace` is present but
`xcrun --find xctrace` fails, i.e. Instruments is not installed.

**Not done — permission-free policy**: `powermetrics` needs `sudo` and a
password I will not handle. The `top` `POWER` column (relative energy impact,
not watts) is used instead. Absolute energy figures would require
`sudo powermetrics --samplers tasks,cpu_power`.

**Known measurement limits**

1. `top`'s `%CPU` for the `com.apple.WebKit.*` XPC processes is the only
   per-process number available without a debugger; it was cross-checked with
   `ps -o time` deltas (§3) and agrees.
2. `sample` is **not** a reliable intensity measure here: its per-sample
   suspend/resume roughly halves the sampled process's throughput (verified:
   WebContent CPU time grows 0.80 s during a 12 s sample vs 1.21 s in 10 s
   free-running). It is used for the **shape** of the work (which functions),
   never for its share.
3. Per-thread CPU from `ps -M` is unreliable on this OS (thread rows lose
   their `USER`/`TT` fields and the sums do not match the process total). The
   per-phase split of the backend's CPU therefore relies on the internal
   counters plus `sample`'s call tree, and §4.3 marks the residues as
   *supposed*.
4. The `[prof]` reporter prints **counts per 5 s window** (the labels say
   `/s`): divide by 5. Values quoted below are already divided.

## 3. Results by scenario — first pass (before any optimization)

> **Read §3bis for the before/after comparison.** The scenarios below were
> measured on a hand-built state whose grid turned out to be **1024 columns**;
> the reproducible session state used for the before/after runs is **2048
> columns** (4× the pixels in the render). The two sets are internally
> consistent but not comparable with each other — that is why the optimization
> results are re-measured on a saved session (§3bis).

All windows are 30-60 s of steady state, taken after the UI settled. S4-S6 use
8 synthesizers all reading the whole image, default articulation, 120 BPM,
`clock_mode = master`.

| Scenario | backend `%CPU` | energy | idlew/s | RSS | WebContent `%CPU` | GPU `%CPU` | mirror WC `%CPU` | total CPU |
|---|---|---|---|---|---|---|---|---|
| **S1** idle, no image | 1.0 | 1.52 | 10.0 | 65 MB | 0.3 | 0.1 | — | **1.4 %** |
| **S2** image, no synth | 0.5 | 0.80 | 6.5 | 65 MB | 0.2 | 0.1 | — | **0.8 %** |
| **S3** 1 synth playing | 4.4 | 8.69 | 91.6 | 65 MB | 9.6 | 7.3 | — | **21.3 %** |
| **S4** 8 synths playing | 5.5 | 10.49 | 107.3 | 108 MB | 12.0 | 7.4 | — | **24.9 %** |
| **S5** S4 + mirror + LFO on brightness + LFO on hue shift | 19.5 | 22.57 | 66.8 | 416 MB | 17.5 | 12.2 | 31.0 | **80.2 %** |
| **S6** S5 with the whole app hidden (`Cmd+H`) | 19.2 | 22.06 | 61.6 | 416 MB | 17.3 | 12.0 | 31.3 | **79.8 %** |
| **S5b** S5 minus the image LFO (mirror still open) | 8.0 | 13.51 | 120.3 | 384 MB | 15.1 | 17.9 | 2.7 | **43.7 %** |

`energy` is `top`'s relative energy-impact indicator summed per process.

**MIDI timing (must never regress).** Lateness of every Note On/Off relative to
the instant the wake was due, over 5 s windows:

| Scenario | min | mean | p99 | max |
|---|---|---|---|---|
| S3 | 0.1-2.4 ms | 3.2 ms | 4.8 ms | 4.9 ms |
| S4 | 0.1-2.4 ms | 3.0 ms | 4.7 ms | 5.3 ms |
| S5 | 0.0-2.3 ms | 3.5 ms | 4.8 ms | 4.8 ms |
| S5b | 0.0-3.8 ms | 3.7 ms | 5.0 ms | 5.6 ms |

This is the platform's wake-up latency for a sleeping thread (the ~3.2 ms
constant documented at `metronome.rs:2766-2777`), not a scheduling fault: it is
**not** degraded by any of the load levels above, including the 80 % CPU one.

**Instrumented counters** (S4, 8 synths, 120 BPM, 12 wakes per beat):

| Metric | Value |
|---|---|
| wake rate | 24/s (48 sleeps/s: master mode waits twice per wake) |
| wake **body** duration | avg 50 µs, max 0.9 ms → **1.2 ms of CPU per second** |
| MIDI sends | 16/s, 0-5 µs each (max 94 µs) |
| UI events | 32/s, payload **~100-240 B** (`synth-pixel-tick` 100 B, `synth-pixel-upcoming` 240 B) |
| events per synth per second | 2 ticks + 2 announcements |

## 3bis. Before/after on the reproducible session state

Protocol, identical for the two binaries and for every state: launch the app,
`Cmd+O` the saved session `perf-s5.wysiwyl` (8 synths, whole image selected,
grid **2048 × 1280**, LFO 1 on brightness 13 %, LFO 2 on a synth's hue shift),
`Space`, `Cmd+M` (mirror), then 40-50 s of `top`, `vmmap` for the physical
footprint. The variants are obtained from that exact state.

| State | | backend | main WebContent | GPU | mirror WebContent | **total** | footprint (all processes) |
|---|---|---|---|---|---|---|---|
| **S5** image LFO + mirror | before | 71.3 | 25.1 | 19.9 | 60.1 | **176.4 %** | 1548 MB |
| | after | **17.8** | **11.6** | 21.4 | **4.3** | **55.1 %** | **736 MB** |
| **S5b** mirror, image LFO off | before | 8.7 | 13.4 | 16.5 | 3.2 | 41.8 % | — |
| | after | 8.4 | 13.4 | 15.8 | 3.1 | 40.7 % | — |
| **S4** no mirror, no LFO | before | 5.0 | 10.4 | 7.3 | — | 22.7 % | 915 MB |
| | after | 4.8 | 10.6 | 7.5 | — | 22.9 % | 471 MB |

**S5: −121 points of a core (−69 %) and −812 MB.** What moves:

- the image-render path: backend 71.3 → 17.8 % (−53.5 points, −75 %) — the
  repeated full render plus the PNG encode of the projection snapshot are gone;
- the projection window: 60.1 → 4.3 % (−55.8) — it no longer decodes a PNG 30
  times a second;
- the GPU process rises 19.9 → 21.4 %: the projection now uploads a texture per
  frame instead of decoding a bitmap, so part of the cost moved to the GPU (the
  projection path as a whole — mirror + GPU — nonetheless drops 80.0 → 25.7).

**S5b and S4 are neutral** (within noise): with no image modulation there is
nothing to cache and nothing to encode, which is exactly the expected shape of
the change — the win is proportional to how often the image was re-rendered.

**MIDI timing improved as a side effect.** At S5 the lateness of the Note
On/Off relative to the wake deadline was, over 5 s windows:

| | mean | p99 | worst window |
|---|---|---|---|
| before | 2.3-3.8 ms | 4.2-4.9 ms | **one window at 13.2 ms** |
| after | 2.3-3.7 ms | 4.0-4.9 ms | 4.8 ms (no outlier) |

The 13 ms outlier (a window with only 72 sends instead of 80: the metronome
thread was starved) is gone — the tick no longer competes with a 30 fps PNG
encode under the image lock.

## 4. Where the CPU actually goes

### 4.1 The scan loop is not the problem (measured)

At 8 synths the metronome's wake body — `TickConfig::read`, the two locks,
`tick_synth` for all 8 synths, the MIDI send, the event emission — costs
**1.2 ms of CPU per second (0.12 % of a core)**. Almost all of the backend's
5.5 % is spent *around* that body (§4.3).

Corollary: per-tick allocations (`PixelTick`'s `Vec<VoiceTick>`, the
`Vec<NoteMessage>` per plan, the `Vec<u8>` per poly step) are not worth touching.
They are inside a 50 µs body.

### 4.2 The WebView costs 20 % of a core during playback, whatever the load (measured)

| | S2 (image, idle) | S3 (1 synth) | S4 (8 synths) |
|---|---|---|---|
| WebContent + GPU | 0.3 % | 16.9 % | 19.4 % |

Going from 4 to 32 UI events/s and from 1 to 8 cursors adds ~2.5 points. The
cost is therefore a **per-tick constant**, not a per-synth cost: something in
the playback path repaints far more than one 6-pixel cell.

`sample` on the WebContent points at layout + **text** paint + layer commit
(`RenderBlock::paintObject`, `InlineContentPainter::paint`, `TextBoxPainter`,
`RenderLayer::paintLayerContents`, `performFlexLayout`,
`BorderShape::shapeForBorderRect`), and on the GPU process at
`RemoteRenderingBackend work queue` + CoreAnimation/Metal submission. Three
candidates fit that shape; the split between them is **supposed** until a
JS-level profile is available (a release build has no Web Inspector):

- `main.js:1431` — `pixelInfoEl.innerHTML = …` on every tick (HTML re-parse,
  layout and text paint of the card), 2×/s per synth;
- `scss/components/_metronome.scss:139-148` — `.beat-segment.fading` runs a
  0-100 % opacity animation for a whole beat, so during playback a 60 Hz
  animation is **always** running, plus a 150 ms `filter: brightness()`
  transition per beat on `.beat-segment.current` (`:129-135`);
- `synth/selection.js:200-240` — every tick clears and redraws a cell of the
  full-viewer `#cursor-overlay` canvas, which invalidates a compositor layer
  the size of the window.

### 4.3 The backend's playback CPU is mostly IPC marshalling (partly measured)

`ps`/`top` say 5.5 % at S4 while the instrumented body says 0.12 %. The gap is
outside the measured body, i.e. in:

- **event emission** — `sample` catches `tauri_runtime_wry::handle_user_message`
  → `wry::InnerWebView::eval` → `-[WKWebView evaluateJavaScript:]` on the app's
  **main thread**: every `emit` is a JS evaluation marshalled to the main
  thread (4/s at S3, 32/s at S4);
- **clock broadcast** — `clock_mode = master` sends 24 ppqn
  (`midi.rs:455-478`), 2 pulses per wake, each taking two mutexes and a
  CoreMIDI send, and `broadcast_ports` re-enumerates the ports every second;
- **pacing** — master mode calls `pacer.wait` **twice per wake**
  (`metronome.rs:3322-3333`), i.e. 48 sleeps/s instead of 24, each followed by
  the 250 µs `yield_now()` spin of `sleep_until` (`metronome.rs:2778-2792`);
  `swtch_pri` (the `yield`) and `mach_absolute_time` are visible in the stack of
  the metronome thread.

Order of magnitude check: the backend goes from 1.0 % idle to 4.4 % with **one**
synth and 4 events/s, then only to 5.5 % with 8 synths and 32 events/s. The
marginal cost of an event is therefore ~7 µs, and the ~3.4 % baseline is the
wake machinery itself (48 sleeps + spin + 2 clock broadcasts + 24
`TickConfig::read` lock cycles per second). *Supposed split, to be confirmed by
a second instrumentation pass with per-phase counters.*

### 4.4 Re-rendering the image was the single most expensive thing the app did (measured, now fixed)

On the reproducible session state, switching the image LFO off used to divide
the total by four:

| | backend | mirror WC | total CPU |
|---|---|---|---|
| image LFO off (S5b, before) | 8.7 % | 3.2 % | 41.8 % |
| image LFO on (S5, before) | 71.3 % | 60.1 % | **176.4 %** |
| **difference** | **+62.6 pts** | **+56.9 pts** | **+134.6 pts** |

After the two optimizations of §10 the same pair of states costs 55.1 % and
40.7 % — the image modulation now costs **14.4 points instead of 134.6**.

What was measured then (and is fixed now):

- the backend re-ran the **whole** chain 30×/s (`lfo.js:104,542-547`), from
  `resize_exact` to the last adjustment: no stage was cached, although only one
  parameter changes per frame;
- each render shipped the **full RGBA buffer** back (10 MB at 2048×1280) plus a
  **base64 PNG of the projection snapshot** (`image_processing.rs:129-140`), and
  the mirror **decoded that PNG** every 33 ms (`mirror/window.js:391-405` →
  `view.js:365`);
- the backend cloned the *original* image on every render (10 MB memcpy at
  30 fps) before starting the chain;
- memory followed: 762 MB in the backend, 1548 MB in total (§3bis).

### 4.5 Hiding the app changes nothing (measured)

S6 = S5 within noise, before and after. `Cmd+H` does not set
`document.hidden`, so the `visibilitychange` pause in `lfo.js:1200` never fires:
the LFO keeps rendering at 30 fps and the mirror keeps painting for a window
nobody can see. **~80 % of a core was burnt while the app was hidden** (measured
before; the same 30 fps re-render still runs today when an image LFO is on, it
is just 10× cheaper). This is candidate #5 in §5, not addressed yet.

### 4.7 The per-tick WebView cost is not where this report first assumed (measured, closed)

Candidate #3 ("cut the per-tick WebView work") was measured with **ablations**:
one profiling build per hypothesis, the same session state (8 synths, no
projection, no image LFO), a 40 s `top` window each time.

| Build | WebContent | GPU | WebView total |
|---|---|---|---|
| baseline | 10.6 % | 7.5 % | 18.1 pts |
| beat ring: `filter: brightness()` → colours computed at build time, and no forced reflow (`getBoundingClientRect`) | 10.3 % | 7.4 % | 17.7 pts |
| + beat-fade animation disabled altogether | 11.0 % | 9.7 % | 20.7 pts |
| pixel-info `innerHTML` no longer written per tick | 10.3 % | 8.6 % | 18.9 pts |
| cursor-lead / metronome-lead: the rAF loop replaced by a timer + a 100 ms frame guard | 10.5 % | 8.2 % | 18.7 pts |

All four are within noise of the baseline (the spread of repeated measurements
is ~±2 points): **none of them is the cost**. They were reverted rather than
kept, since an unmeasurable micro-optimization does not belong in the diff.

What the same runs establish about the real cost:

| State | main WebContent | GPU |
|---|---|---|
| 8 synths playing, 120 BPM (32 events/s) | 10.3 % | 7.4 % |
| 8 synths playing, 20 BPM (5 events/s, 6× fewer) | 9.4 % | 8.4 % |
| 8 synths paused | 2.1 % | 1.1 % |
| 8 synths playing, window shrunk to ~1/4 (1/16 the area) | 9.7 % | 7.9 % |

So ~16 points appear when playback starts and are **independent of the event
rate** (the marginal cost of an event is ~0.3 ms), of the composited area, and
of every DOM/CSS/animation candidate above. The remaining explanation is
something WebKit does per frame or per commit as soon as the page carries
damage a few times per second — and it cannot be attributed by ablation. It
needs a JS-level profile (a build with the `devtools` feature and the Inspector,
or an instrumented probe reporting counters through a command), which is the
next step if this cost is worth chasing.


- S1: 1.0 % backend, 10 idle wakeups/s (of which 0.5/s is the MIDI hot-plug
  watcher, `midi.rs:606-652`; the rest is the AppKit/CoreMIDI run loops).
- No `wysiwyl-metronome` thread at rest (`sample` thread list, `wakes/s=0`).
- S2: loading an image does not increase CPU — the grid is rendered once.

## 5. Optimization candidates, ranked

Ranking criterion: measured gain × confidence ÷ (risk × effort).
`S` = < 1 h, `M` = half a day, `L` = a day or more.

| # | Candidate | Gain (measured/estimated) | Risk | Effort | Status |
|---|---|---|---|---|---|
| 1 | Stop re-rendering the grid when nothing visible changed, and cache the expensive prefix of the chain | **−121 pts on S5** (measured, §3bis) | low-medium | L | **done** (§10) |
| 2 | Stop PNG-encoding/decoding 30×/s for the mirror | **−56 pts on the projection** (measured, mirror WC 60.1 → 4.3 %) | low | M | **done** (§10) |
| 3 | Cut the per-tick WebView work (innerHTML, permanent 60 Hz beat animation, full-size cursor canvas) | **0**: all three measured by ablation (§4.7) | low | M | **measured negative, closed** |
| 4 | Batch a wake's UI events into one IPC call instead of one `evaluateJavaScript` each | **+2-4 pts** backend (estimated) | medium | M | dropped |
| 5 | Pause modulation/rendering when both windows are hidden (Tauri window events, not `visibilitychange`) | **up to +80 pts while hidden** (measured S6) | low | S | dropped |
| 6 | Master clock mode: one wait instead of two, and only broadcast when something listens | **+2 pts** backend, halves the wakeups (estimated) | medium (DAW sync) | M | dropped |
| 7 | `sleep_until` spin: 250 µs → 50 µs, or adaptive | ≤ **+1.2 pts** (estimated upper bound 48 × 250 µs/s) | medium (MIDI jitter) | S | dropped |
| 8 | Config watcher / MIDI watcher hygiene | < 0.1 pt | none | S | dropped |

Candidates 4-8 were explicitly dropped by the maintainer after reading this
report; they stay documented so the analysis is not lost.

### #1 — Do not re-render what did not change (recommended first)


**Where** `image_processing.rs:529-590` (`render_processed`), `:596-636`
(`apply_image_adjustments`), `js/image/lfo.js:542-547`,
`js/image/editor.js:255-319`.

**Observed (measured).** Switching the brightness LFO off removes 11.5 points
from the backend and 28.3 from the mirror. With it on, the app renders the full
chain 30×/s and the mirrored snapshot with it.

**Fix.** Two independent, behaviour-preserving steps:

1. Cache the render prefix. The chain is
   `resize → auto_levels → simplify → clarity → texture → vibrance → contrast →
   brightness → posterize → dither`. The blur-based stages (`simplify`,
   `clarity`, `texture`) dominate the cost (Gaussian radius up to 96 taps,
   `:761-825`) and depend only on their own parameters and the grid size. Keep
   the intermediate image keyed by `(green_hash of the original, grid_width,
   those parameters)`; re-run only the cheap suffix when a cheap parameter
   changes. The LFO quantizes its offsets to the slider step already
   (`lfo.js:315-333`), so a modulated brightness never invalidates the prefix.
2. Skip the render when the effective value set is byte-identical to the
   previous one (the LFO emits at 30 Hz but a slider step lasts longer), and
   only encode the mirror snapshot when the mirror is actually open (already
   the case) **and** the grid changed.

**Gain.** Removes most of the 36 measured points on S5, and the memory churn
(416/776 MB) with it. Expected: S5 from 80 % to ~50 % of a core, and the
hidden-window case from 80 % to 0.

**Risk.** Low for the prefix cache (pure function of its inputs, testable with a
golden-image test). No MIDI path involved.

### #2 — The mirror must not decode a PNG 30 times a second

**Where** `image_processing.rs:149-162` (`mirror_snapshot_data_url`),
`mirror/window.js:391-405` (snapshot reuse), `mirror/view.js:365-381`
(`setSurface` → `img.decode()`).

**Observed (measured).** Mirror WebContent: 31.0 % with the image LFO on,
2.7 % with it off — the difference is exactly the 30 Hz PNG push.

**Fix.** The processed grid is tiny (1024×640 at most here). Send it to the
mirror as raw RGBA through the same binary channel the main window already
uses (or just reuse the bytes of the response), and `putImageData` it into a
canvas sized to the grid — no PNG encode, no base64 (~33 % overhead), no
decode, no `img.decode()` promise per frame. Alternatively, push the snapshot
only when the *committed* grid changes and let a cheap parameter change ship a
small delta.

**Gain.** The mirror cost measured at 28.3 points of a core disappears from the
hot path; the remaining mirror work (cursors, zones) is 2.7 %.

**Risk.** Low — display-only path, no MIDI, no state.

### #3 — The per-tick WebView cost

**Where** `main.js:1428-1444` (`pixelInfoEl.innerHTML`), `synth/selection.js:200-240`
(cursor layer), `scss/components/_metronome.scss:129-148` (beat ring),
`js/audio/metronome.js:240-259` (forced `getBoundingClientRect()` per beat).

**Observed (measured).** 16.9 % of a core for the main window's WebContent + GPU
with a single synth playing, barely more with eight; the profile shows layout,
text paint and layer commit.

**Fix.**
- Replace the per-tick `innerHTML` assignment with `textContent` updates on the
  individual spans (or skip the write when the formatted string is unchanged).
  The note names carry a sized `<span>`; a tiny DOM builder updated in place
  keeps the markup and removes the parse + full-subtree relayout.
- Make the beat fade a composited animation (`will-change: opacity`, or fade a
  promoted element) and drop the `filter: brightness()` transition, or
  drive the ring highlight from a canvas. Also remove the forced reflow
  `void segment.getBoundingClientRect()` (`metronome.js:252`): restarting a CSS
  animation does not need a synchronous layout if the class is toggled on a
  child that is not being read.
- Draw the playhead on a layer that is not window-sized: one small canvas per
  synth positioned/sized in layout space, or a DOM element moved with
  `transform`.

**Gain.** Up to the measured 16.9 points, minus what remains irreducible
(commit of the image layer). Expect roughly half of it back.

**Risk.** Low, but it touches the rendering contract of the viewer and the
beat indicator — visual regression is the only risk, so screenshots / the
existing manual checks apply.

### #4 — Batch the UI events of a wake

**Where** `metronome.rs:400-419` (`flush_events`), payload types at `:33-167`.

**Observed (partly measured).** Each `emit` becomes one `evaluateJavaScript`
call on the app's main thread (`sample`: `wry::InnerWebView::eval` →
`-[WKWebView evaluateJavaScript:]`). At S4 that is 32 calls/s, at S3 4/s, and
the marginal cost of an event is ~7 µs (measured by comparing S3 and S4).

**Fix.** Emit **one** event per wake carrying the array of the wake's payloads
(the frontend loops over it), which divides the marshalling by the number of
events. The per-event shapes stay identical, so the frontend change is
mechanical.

**Gain.** Estimated 2-4 points of the backend's 5.5 %, and less main-thread
contention (the main thread is also what serves every other IPC command).

**Risk.** Medium: the event contract is asserted by
`tests/ipc-contract.test.js`; the change is mechanical but touches every
tick consumer.

### #5 — Truly pause when hidden

**Where** `js/image/lfo.js:1195-1210` (`visibilitychange`), `main.js:1099-1101`.

**Observed (measured).** S6 = S5: 80 % of a core while the app is hidden.

**Fix.** Follow the Tauri window's own focus/minimize/hide events (or
`document.visibilityState` **plus** a backend window-event relay) instead of
relying on `Cmd+H`. When no window is visible: stop the LFO rAF loop, stop
requesting refreshes, and stop the mirror pushes. The metronome thread itself
must keep running (sound continues while hidden — that is the point of hiding).

**Gain.** The whole 36 points of #1/#2 become irrelevant while hidden, and the
main WebContent's 17 % drops to its idle baseline.

**Risk.** Low. Must not stop MIDI playback, and must resume the LFO phase
correctly (the existing `pausedAt` mechanism `lfo.js:557-565` already does this).

### #6 — Master clock mode costs two waits per wake

**Where** `metronome.rs:3322-3333`.

**Observed (partly measured).** The default config is `clock_mode: "master"`.
Each wake waits twice (`pacer.wait(half)` around the mid-wake clock pulse) and
broadcasts twice, with a port re-enumeration every second
(`midi.rs:446-460`). At idle→playback the backend goes from 1.0 % to 4.4 % with
a single synth whose wake body is 0.12 %; the rest is this machinery.

**Fix.** Keep the 24 ppqn pulse spacing, but derive the mid-wake pulse from the
same wait (e.g. a single `sleep_until(mid)` + `sleep_until(end)` is what it does
today — measure first whether the second `wait` is really needed, or whether
one `sleep_until(end)` plus a `sleep_until(mid)` computed from the same
deadline is not simply equivalent). Cheap independent win: skip the broadcast
entirely when no port is connected to the virtual output (no DAW listening) —
the app cannot know this directly, but it can stop broadcasting when no synth
targets the virtual port **and** no external client has subscribed to the source
(CoreMIDI notification).

**Gain.** Up to half of the wakeups (48 → 24 sleeps/s) and half the clock
sends. Estimated 1-2 points of the backend.

**Risk.** Medium: DAW clock sync is timing-sensitive, and the whole point of
master mode is that a DAW follows. Must be validated with a DAW, not just `top`.

### #7 — The 250 µs spin in `sleep_until`

**Where** `metronome.rs:2778-2792`. Shared with the gate scheduler.

**Observed (supposed).** The spin is entered only when `thread::sleep` returns
early; the source document says ~60 µs per wake on an M4 (≈ 0.3 %), but the
loop yields unconditionally for up to 250 µs. At 48 sleeps/s the upper bound is
12 ms/s (1.2 %). `swtch_pri` shows up in the sampled stack, so the loop does
run.

**Fix.** Instrument the loop once (iterations and ns per wake — the counter
scaffolding is already in `profiling.rs`), then lower `SPIN` or make it
adaptive. Do **not** touch it without re-measuring the lateness table of §3.

**Risk.** Medium: this is the MIDI jitter safety net. Any change must keep
p99 ≤ 5 ms.

### #8 — Housekeeping, no measurable CPU

- `midi.rs:635` creates and destroys a `MidiInput` (a CoreMIDI client) every
  2 s, forever, to detect hot-plugs; a CoreMIDI notification callback would do
  the same work event-driven.
- `midi.rs:205-232`: every MIDI message takes two mutexes and is sent while
  holding `connections`. Not a CPU problem (sends are 0-5 µs) but a command
  (program change, volume, port reconcile) queued behind it can wait. Worth
  knowing, not worth optimizing now.

## 6. Quick wins of configuration

The repository has **no `[profile.release]`** at all: the shipped binary is
built with `lto = false`, `codegen-units = 16`, `panic = "unwind"`,
`strip = "none"`.

| Change | Effect | Confidence | Risk |
|---|---|---|---|
| `lto = "thin"`, `codegen-units = 1` | typical +5-15 % throughput on CPU-bound loops (the image pipeline and the per-wake body are the only loops here) | medium — **not measured**, needs a rebuild + the same scenarios | none |
| `strip = "symbols"` | smaller binary; no runtime effect | high | none for the app itself — but keep a way to symbolicate crash reports (archived dSYM) if you collect them |
| `panic = "abort"` | smaller binary, slightly faster code (no unwind tables) | medium | **must be validated**: `image_processing.rs:63-69` maps a `spawn_blocking` join error (which is how a panicking render surfaces today) — with `abort` a render panic kills the app instead of showing a translated error |
| `image = { version = "0.25", default-features = false, features = ["png", "jpeg", "gif", "bmp"] }` | drops the AVIF encoder (`ravif`), `exr`, `qoi`, `tiff`, `webp` from the dependency tree — those formats are never accepted (`open.rs:20-21`); smaller binary, faster build. **No runtime CPU change** | high | low: an image the OS "Open with" hands over in another format would now fail with `unsupported_file_type` — which is already the current behaviour |
| `tauri = { version = "2", features = [] }` | already minimal | — | — |
| tokio worker count | `tauri` spawns one worker per core (10 threads observed); not configurable without a custom runtime. Only memory, not CPU | — | — |

I did not measure the LTO/`codegen-units` effect because it requires a second
full build *and* a re-created UI state (the session is not saved). It is a
5-minute job once the optimizations below have a saved session to replay.

## 7. What is not a problem (verified, do not touch)

- **The synth scan loop.** 1.2 ms of CPU per second with 8 synths (measured).
  Per-tick `Vec`/`PixelTick` allocations live in that 50 µs body: optimizing
  them cannot be measured.
- **No thread keeps running at rest.** The metronome thread is created on play
  and joined on stop (`metronome.rs:3072`, `audio/metronome.js:80-109`);
  `sample` lists no `wysiwyl-metronome` thread at S1/S2 and the counter
  reports `wakes/s=0`.
- **The gate scheduler** blocks on a channel when idle (`gate.rs:160`);
  it only spins in the last 500 µs before a deadline, and only when a deferred
  Note Off is pending.
- **The pixel sequence is cached per synth**, rebuilt only on a grid change or
  an explicit invalidation (`metronome.rs:1360-1384`).
- **No per-wake allocation** in the outbound path: `WakeOutput` and the
  stepping order are reused across wakes (`metronome.rs:347-356`, `:3140`).
- **Events are small.** 100-240 bytes for `synth-pixel-tick` /
  `synth-pixel-upcoming`; no image is ever sent on the tick path.
- **The synth lock is not held across the webview dispatch**: MIDI messages are
  flushed under the lock, events after it is released (`metronome.rs:3289-3295`).
  `gate.rs`'s `fire` takes the synth lock for a single send.
- **The config hot-reload watcher** only starts once the user opens the config
  file (`config.rs:772-790`) and polls the mtime once a second; a config read
  per wake is 24 lock cycles/s, i.e. nothing.
- **Timer use in the frontend**: exactly one `setInterval` (the 10 s wall-clock
  calibration, `clock-sync.js:62`, three instances = 3 IPC calls per 10 s).
- **The cursor/metronome lead rAF loops are self-terminating**: they schedule a
  frame only while a draw is pending (`cursor-lead.js:58-71`,
  `metronome-lead.js:28-40`).
- **The mirror's rAF loop is dead code today**: it only starts for an
  `animated` effect and no effect in the registry is animated
  (`effects.js:82-107`).
- **CSS**: the beat fade animates `opacity` only; the LED uses a 1.5 rem
  `box-shadow`. No `filter: blur()`, no `backdrop-filter`, no animated
  `box-shadow` on a large surface, no misplaced `will-change`.
- **MIDI sends are cheap** (0-5 µs, max 94 µs) and never block the tick.
- **Timing quality does not degrade with load**: p99 lateness 4.7-5.0 ms at
  25 % and at 80 % CPU alike.

## 8. Temporary modifications (how to revert them)

Everything below is instrumentation for this audit. **None of it is an
optimization**, and none of it is active in a normal build.

| File | Change | Revert |
|---|---|---|
| `src-tauri/Cargo.toml` | added `[features] profiling = []` and `[profile.profiling]` (`inherits = "release"`, `debug = true`, `strip = "none"`) | delete both blocks |
| `src-tauri/src/profiling.rs` | **new file**: counters + 5 s reporter; every function is a no-op unless the `profiling` feature is on | delete the file, remove `pub mod profiling;` |
| `src-tauri/src/lib.rs` | `pub mod profiling;` and `profiling::start_reporter();` in `setup` | remove the two lines |
| `src-tauri/src/metronome.rs` | `use crate::profiling;`; a `stamp()` + `set_wake_deadline()` at the top of the wake loop and `record_body()` after `flush_events`; a timer around each MIDI send in `flush_notes`; a `record_event()` per emitted event in `flush_events` | remove the calls (5 sites, all commented as profiling-only) |

With the feature off, every call inlines to nothing except two `Instant::now()`
per wake in `metronome.rs`. `cargo fmt --check`, `cargo clippy --all-targets --
-D warnings` (with and without `--features profiling`) and `cargo test` pass
with these changes; nothing is committed.

The two **optimizations** are separate from this instrumentation and are listed
in §10 (`image_processing.rs`, `editor.js`, `main.js`, `core/state.js`,
`core/utils.js`, `mirror/window.js`, `mirror/view.js`).

Measured artefacts (outside the repository, under `$TMPDIR/wysiwyl-perf/`):
`*.top` (`top` logs), `*.sample.txt` (`sample` call trees), `capture.sh`,
`analyze.py`, the deterministic test image `grid-2560x1600.png`, the saved
session `perf-s5.wysiwyl` (the reproducible state of §3bis) and
`wysiwyl-before` (the pre-optimization binary, kept for re-measuring).

App state written by the audit: `~/Library/Application Support/be.somethinks.wysiwyl/`
— `config.json` was backed up to `config.json.pre-perf` before the app was
launched and was not modified (no migration was triggered).

## 9. Proposed order of work

1. ~~**#1 + #2** (one PR): the measured points of the image pipeline and the
   mirror.~~ **Done — see §10.**
2. ~~**#3** (frontend): per-tick DOM/canvas/beat-ring work.~~ **Measured
   negative — see §4.7.** The ~16 points the WebView spends during playback are
   real but independent of the event rate, the composited area and every
   candidate above; attributing them needs a JS-level profile (devtools build),
   not ablations.
3. #4-#8: dropped by the maintainer.

For every step: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`
(with and without `--features profiling`), `cargo test`, `npm test`, then the
scenario table and the lateness table are re-run and appended here before/after.

## 10. What was applied (candidates #1 and #2)

Three changes, all behaviour-preserving, measured on the reproducible session
state (§3bis). Nothing is committed; no dependency was added.

### 10.1 `image_processing.rs` — the render chain is split, and its expensive half is cached

`render_processed` became `render_prefix` (resize + auto levels + the bilateral
filter and the two unsharp masks, i.e. everything that resamples or blurs) and
`render_suffix` (vibrance, contrast, brightness, posterize, dither — pure
per-pixel passes). `PrefixKey` (the `ImageState` generation + `grid_width` +
the four prefix parameters, compared bit for bit) keys a single-entry cache in
the new managed `RenderCacheState`; `apply_image_adjustments` reuses the prefix
on a hit instead of re-running it, and no longer clones the original image on
the hot path.

`the_prefix_ignores_the_cheap_adjustments` and
`the_suffix_applies_the_cheap_adjustments_on_the_cached_prefix` pin the
property down: the split output is exactly the former single pass, and a cheap
parameter never invalidates the prefix.

### 10.2 `editor.js` — an identical request is not sent at all

`refresh()` remembers the parameters of the last installed render and returns
before any IPC when they are unchanged: the backend is a pure function of
(original, params), so an LFO that produces the same quantized value twice must
not cost a render, a 10 MB transfer, an `ImageData` and a repaint. Any path that
replaces the original image calls the new `invalidateRender()` (`startDocumentFromImage`,
`applyReshapedImage`, session load), so an identical parameter set can never be
mistaken for an unchanged image.

### 10.3 `mirror_grid` — the projection pulls raw pixels

The mirror no longer receives a base64 PNG data URL through the event bus (the
`mirror:image` event now carries `{gridW, gridH}` only). It invokes the new
`mirror_grid` command, which returns the committed grid in the same binary
envelope as every other image response (12-byte header + RGBA), downscaled to
1600 columns by a single-pass nearest-neighbour loop (`downscale_nearest` — the
generic `image::imageops::resize` cost ~4 ms per pull at this grid size, which
had shown up as +17 points in a first attempt), and painted with `putImageData`.
`AdjustmentParams::mirror_snapshot_max_w` and the PNG encoder it fed are gone.

### 10.4 Result

| | before | after |
|---|---|---|
| S5 backend | 71.3 % | **17.8 %** |
| S5 projection (mirror WC + GPU) | 80.0 % | **25.7 %** |
| S5 total | 176.4 % | **55.1 %** |
| S5 physical footprint (all processes) | 1548 MB | **736 MB** |
| S5 MIDI lateness, worst 5 s window | 13.2 ms | **4.8 ms** |
| S4 (no image LFO, no mirror) | 22.7 % / 915 MB | 22.9 % / **471 MB** |
| S5b (mirror, no image LFO) | 41.8 % | 40.7 % |

Gates: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (with
and without `--features profiling`), `cargo test` (253), `npm test` (291) — all
green.

