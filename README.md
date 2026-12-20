# Wysiwyl

*What You See Is What You Listen*

*[Version française](README.fr.md)*

Wysiwyl is a Tauri desktop app that turns an image into music: load a picture, turn it into a pixel grid, and let one or more synthesizers read that grid to produce real-time MIDI notes — color becomes pitch, brightness becomes rhythm.

## Features

### Image
- Native load dialog; preview with an original/processed toggle.
- Pixel grid: number of columns (log slider, height deduced from the aspect ratio); shrinking the grid re-clips the zones. Each cell keeps its dominant hue and its average luminance: fine text stays legible and saturated details keep their pitch instead of being washed out.
- Adjustments: brightness, contrast, vibrance, posterize, texture, clarity, simplify and auto levels, plus Floyd–Steinberg dithering. While dithering is on, the Simplify and Posterize sliders drive its diffusion and levels; flipping the toggle mirrors both sliders so the two modes stay coherent. Double-click a slider to reset it.
- Rotation (90° steps), crop (free or 1:1 / 4:3 / 3:2 / 16:9), fine rotation and perspective; zoom/pan the preview with the wheel and drag.
- While a synth plays, the structural controls (load, rotate, crop, transform, grid) lock; value adjustments stay live and apply at the next step.
- **Projection window** (second screen, fullscreen): stacks the original and the processed grid. A masking effect pierces the top layer — *Drag* (a fading trail behind each playhead) or *Frontline* (the perpendicular line) — with adjustable length, fade and tint. The "Show original" toggle swaps the two stacked layers. Zones are hidden by default and cycled with a button (all synths / visible only / none).

### LFOs
- Three LFOs (cyan, magenta, dark yellow) with 5 waveforms (sine, triangle, saw, square, sample & hold) and a frequency set by dragging the graph (in Hz or metronome beats; double-click resets).
- Each LFO can drive any adjustable setting — the seven image sliders, plus each synth's hue shift and channel volume — with its own amount and phase (100 % = anti-phase). Amount and phase can be set before an LFO is assigned, and are kept when it is cleared. One LFO can drive several settings. A dot next to a slider assigns it; a ghost thumb and the readout follow the modulated value.
- Hiding or minimizing the window while nothing plays stops the modulation (nothing to see, nothing to hear) and it resumes on its phase when the window comes back. During playback the modulation always keeps running, visible or not: the processed image and the modulated hue/volume *are* the sound, so a window state can never alter a performance. The engine clocks the modulation while the window is hidden (the web view's animation clock can be suspended there); if the operating system freezes the page entirely, nothing can run and the modulation resumes when it comes back.

### Synthesizers
Create any number of independent synthesizers, each reading the grid on its own and sending MIDI in real time, driven by a shared metronome.

- **Modes** — Monophonic (hue → one note, with a 0–360° hue-shift slider; a pixel with no hue at all — grey, black, white — plays the middle of the range, so a grayscale image is not stuck on its lowest note) or Polyphonic (R/G/B read independently → a 1-to-3-note chord; channels can be toggled, hovering them shows their intensity map).
- **Zones** — select the played pixels with rectangles, lassos or a magic wand (adjacent/non-adjacent, adjustable tolerance). Stored as exact connected components; a click/drag from a free pixel adds, from a selected one removes; editable during playback. Hover a pixel to preview its note. Selection runs on the whole grid at once, so a lasso or a wand stays fluid and instantly committed even on a large image, and anything traced outside the image is clipped to it.
- **Highlight** — the **Zones** title of the expanded synth cycles a full-grid picture of what it will read: Off → Note → Rhythm. *Note*: every pixel takes the hue the synth reads it as — the centre of the band of hues that plays the note it will play, so the picture shows which hue region is being read as which note (with only the bass range enabled, the whole hue circle is spread over A0–B2, like the ruler under the hue shift). Two pixels playing the same note share a colour; in the sector mappings the pitch class shares its sector's hue and the octave varies the saturation, silenced pixels staying dark grey. *Rhythm*: a grey level of the duration each pixel will play, on an absolute scale (sixteenth = black, eighth = dark grey, quarter = mid grey, half = light grey, whole = white); the cycle skips it while a single note length is enabled (one flat shade) or while the play pattern drives the reading (its rests decide the sequence), and drops it back to Off if either changes meanwhile. It follows the parameters, the image and the LFOs live, never blocks the zone tools, and is neither saved with the session nor sent to the projection window.
- **Silences** — Shift toggles a manual silence on the selected pixels (still travelled by the playhead, silent), Alt+Shift removes it.
- **Reading** — direction (left→right, right→left, top→bottom, bottom→top, two spirals); a "sort" toggle merges the zones into one sweep by absolute position.
- **Transport** — play/stop, rewind, step forward; loop, back-and-forth or one-shot; per-synth tempo ratio (1/2 … 2 of the metronome) and note offset (0–50 % of its own step, delaying the Note On and its Note Off together).
- **Launch quantization** — a global **Off / Beat / Bar** setting (next to the kill switch): a started synth waits for the next beat or bar of the metronome before its first note, its play button blinking on the beat while it is *armed*; **Off** starts immediately. Saved with the session. A second click on an armed synth cancels it; stop, the kill switch and the end of a one-shot always fire at once. A synth with no zone never arms: starting it does nothing (and does not start the metronome) until a zone is drawn.
- **Note lengths** — sixteenth, eighth, quarter, half, whole: the pixel's brightness picks its length; reverse, ternary (triplets), sustained/pizzicato articulation and legato are available. The normal-mode selection and the play pattern's step length are two independent states: switching modes never overwrites the other, and the normal selection comes back exactly when the pattern goes off.
- **Timing** — quantize to the master bar (the step rate is snapped so the bar holds a whole number of steps, derived from the time signature; note lengths are never cut) and chance (per-step play probability).
- **Play pattern** — per-synth gate: only the checked steps of its own tempo play a pixel. The pattern is built from N-step sections (N = the time signature's numerator, up to 16 steps in total); checks and rests advance the pattern, a rest leaving the playhead on the same pixel, so no pixel is skipped. Sections can be added (a copy of the previous one) or the last one removed; at least one step always stays checked. Counted in the synth's steps, not in metronome beats. Every step — rests included — lasts the pattern's step length (the shortest enabled note length until one has been picked for it): the pixel brightness then no longer picks a duration, and the legato tie and the brightness → length inversion are disabled while the pattern drives the reading (their values are kept and come back when it goes off).
- **Accent** — per-step velocity levels (off / weak / normal / strong) that cycle over the measure's beats, multiplied by global values from the config file.
- **Note range** — cumulative bass (21–47), medium (48–71), treble (72–108) filters (bounds configurable), one per voice in polyphonic mode; the note is rescaled across the allowed range, whose bounds — and the low note of every octave it contains — are marked under the hue-shift slider in linear mode.
- **Scale** — snap the notes to a scale defined in the config file (the 14 built-ins are the defaults), with a selectable tonic (a scale holding all twelve semitones = no quantization).
- **Sector mapping** — the monophonic hue → note mapping can stay linear (Off) or split the hue circle into one equal sector per scale degree, starting on the tonic; inside a sector the hue plays that degree's octaves low→high or high→low. A sector ruler under the hue-shift slider shows the boundaries and notes. A degree absent from the note range falls back to the linear mapping for that hue.
- **Velocity** — min–max window, in relative (rescale, never below 8 so a desaturated pixel stays audible) or clamp mode; the pixel's alpha fades it, and a fully transparent pixel is a rest.
- **MIDI** — port, channel (1–16, first free by default), channel volume (CC 7) with mute, and bank/program selection.
- **Organisation** — color tag, zone-highlight toggle, info panel (pixel, note, ranges), rename (double-click), reorder by drag, copy parameters/zones from another synth, safe removal (click twice), save as default template.
- **Contextual help** — a footer button enables hover explanations on any control.
- **List** — play all / stop all and a panic button (cuts every sounding note); the metronome starts and stops on its own.
- **Scenes** — save ordered combinations of synths under the stack: add a scene, toggle the synths it includes, play it (selected synths start, the others finish the current beat or bar then stop, following the launch quantization), drag to reorder, delete. A launched scene stays highlighted until its last non-shared synth stops; a newer scene takes over any shared synths. An armed launch uses a distinct amber highlight. Its button becomes the quantized stop/cancel control. The panel can be collapsed from the arrow left of its title. Only one empty scene is kept. Scenes are saved with the session.

### MIDI Output
- The first available port is connected at startup; each synth can target its own port (opened lazily).
- Real-time Note On/Off with clean note-offs; the engine runs at 12 wakes per beat, so note lengths stay accurate.

### Using Wysiwyl with a DAW
- **Virtual port** "Wysiwyl" (output): appears as a MIDI input in the DAW to drive a software instrument. Windows has no virtual ports — use loopMIDI instead.
- **Tempo sync**: the app also exposes a virtual input port; send the DAW's MIDI clock to it and the metronome follows the project tempo (blue border around the tempo field, controls disabled, sixteenth-note alignment). Ableton Live on macOS ignores virtual ports: use the IAC bus.
- **Launch quantization in sync mode**: the beat counter follows the incoming clock, so the measure's origin is the moment the app engaged the clock — there is no Song Position Pointer, and the bar is therefore not aligned on the DAW's absolute song position. A synth armed for the "next bar" starts on the first downbeat after the sync engaged.
- **Clock source** (configuration file, key `clock_mode`): *Internal* (own tempo only), *Auto* (default, follows any incoming clock), *Input* (only the input named by `clock_source`) or *Master* (broadcasts its own 24 ppqn clock to every output while playing). This setting has no control in the UI: edit it in the file (reloaded live). In *Input* mode, `clock_source` must be the exact name of an input port — a missing or stale name means no clock is followed.
- The transport always stays in Wysiwyl; the clock only carries the tempo (and, in master mode, the play state).

### Work Sessions
- A single **Browse** button under the viewer opens either an image or a session: an image starts a new untitled document (the previous image, adjustments, LFOs and synths are dropped); a `.wysiwyl` session restores the whole session.
- Save/load a self-contained `.wysiwyl` file: original image (base64 PNG), adjustments, LFOs and assignments, metronome, scenes, and every synth with its full configuration (play patterns included).
- The session save button sits next to **Browse**. It is only active when the document holds an image, at least one synth and unsaved changes. In that case a prompt offers to save before opening another file; opening is locked during playback. A dirty document without an image or a synth has nothing to save and is discarded without a prompt (on open or close). Until the new session is saved, the title bar shows the original image's name.
- Format version 3 (run-length zones); older files are refused with a clear message. Playback state is not restored. Closing a saveable session with unsaved changes prompts to save.
- Crash recovery: if the web view is killed (memory pressure, an unresponsive page) the window reloads on its own, and the restored page reattaches to the engine that kept running — image, adjustments, LFOs, scenes, synths, zones, current session file and unsaved state all come back, playback included. A short notice tells you it happened; a projection window left orphaned by the reload is closed (reopen it from its button). The report lives in memory only: a normal launch never restores anything.

### Global Configuration
A JSONC file — JSON with `//` and `/* */` comments (opened with the gear button) — holds app-wide options, applied at startup; once opened it is watched and reloads live. The file is generated with an English comment for every key, and those comments are preserved when the app saves it. Keys:

- `max_image_size` — longest side of imported images (0 = capped to 8192).
- `default_bpm` — startup tempo.
- `clock_mode` / `clock_source` — clock source and its input port.
- `time_signature` — accent-cycle frame ("4/4", "7/8"… or any "n/d": n 1–16, d 1/2/4/8/16).
- `accent_levels` — velocity multipliers of the four accent levels.
- `note_range_bounds` — low/high note bounds of the bass/medium/treble filters.
- `synth_colors` — palette of the synth color picker.
- `scales` — scales offered in the synth scale selects, in menu order. Each entry holds `name` (free text, unique, used verbatim — not translated), `notes` (semitone offsets from the selected tonic, `0` = tonic, values `0–11`, sorted/deduplicated on load) and `enabled` (whether it appears in the menus). The defaults list the 14 built-in scales; a disabled scale used by an existing synth or session stays available to it as a ghost option, and a session keeps its own copy of the notes.

  ```json
  "scales": [
    { "name": "Major",    "notes": [0, 2, 4, 5, 7, 9, 11], "enabled": true },
    { "name": "My scale", "notes": [0, 1, 4, 5, 7, 8, 11], "enabled": true },
    { "name": "Hidden",   "notes": [0, 3, 6, 9],           "enabled": false }
  ]
  ```
- `default_synth` — template applied to new synths.
- `wheel_trackpad_threshold` — scroll sensitivity of the value fields.
- `pizzicato_gate_ms` — minimum note duration in pizzicato mode.
- `cursor_lead_ms` — how far ahead of the sound the playback cursor, the metronome beat display and the synth play-pattern step are drawn, in ms (0 = disabled).
- `undo_depth` — depth of the zone/silence undo history.
- `quickstart_dismissed_version` — app version for which the quickstart guide was dismissed at startup; empty (the default) shows the guide at the next launch, and an older version shows it again after an update. Managed by the guide's checkbox; edit it back to `""` to see the guide again.

### Keyboard Shortcuts
A footer button opens the full list. Main ones: Space (play/stop all), Shift+Space (panic), 1–8 (reveal a synth), Ctrl/Cmd+1–8 (play/stop), Alt+1–8 (mute), Ctrl/Cmd+Alt+1–8 (rewind), Ctrl/Cmd+S / O (save / open a file), Ctrl/Cmd+Z / Shift+Z (undo / redo), Ctrl/Cmd+M (projection), Esc (cancel), Enter (apply crop/transform).

### Automatic Updates
- Silent check at startup and a manual one from the footer; the button is badged and the title shows the new version.
- "Install and restart" downloads the signed bundle, verifies it against the app's minisign public key, installs and relaunches. Only published stable releases are followed.
- **One-time setup** — `cargo tauri signer generate -w ~/.tauri/wysiwyl.key`, put the public key in `tauri.conf.json` (`plugins.updater.pubkey`) and the private key + password in the `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` CI secrets. macOS builds are ad-hoc signed (`signingIdentity: "-"`), so Gatekeeper still asks on first launch.

## Tech Stack
- **Tauri 2** (desktop app + front/back IPC), **Rust 2021** (image processing, state, real-time MIDI), **vanilla HTML/SCSS/JS** (no framework, no bundler).
- Crates: `tauri`, `tauri-plugin-dialog`, `tauri-plugin-opener`, `tauri-plugin-updater`, `image`, `midir`, `crossbeam-channel`, `serde` / `serde_json`, `base64`.

## Front-end Conventions
- Plain HTML/SCSS/JS: utility classes (`_utilities.scss`, loaded last) + component classes (one file per area) + runtime state classes (`.hidden`, `.active`, `.locked`…).
- `id`s are `querySelector` hooks only — CSS never targets an id; repeated elements use classes and `data-synth-id`.
- Semantic colors: blue = active, red = playing / destructive confirmation, green = transient confirmation.
- `styles.scss` is the entry point; its `@use` order is the cascade. Dynamic markup lives in `src/templates/*.html`, loaded by `js/core/templates.js` and cloned by `main.js`.
- Compiled CSS is committed: after editing SCSS, run `sass scss/styles.scss:css/styles.css scss/mirror.scss:css/mirror.css` from `src/` (Node.js is not required).

## Installation
- [Rust](https://www.rust-lang.org/tools/install) with Cargo, the Tauri system dependencies, and the CLI (`cargo install tauri-cli`). Node.js is not required.

## Usage
```bash
cargo tauri dev     # development
cargo tauri build   # distributable
npm test            # JS tests — cargo test for the Rust ones
```
In the app: load an image and set the grid and adjustments; add synthesizers and pick a MIDI port, channel and color; draw zones; press Play (or "play all"); save the session as a `.wysiwyl` file.

New to Wysiwyl? The guide shown on first launch (footer book button to reopen it) walks through the five steps; the written version is [docs/QUICKSTART.md](docs/QUICKSTART.md).

## Project Structure
```text
wysiwyl/
├── LICENSE
├── README.md / README.fr.md
├── package.json
├── docs/                   # quickstart guides (EN/FR), performance report
├── src/
│   ├── index.html          # main window
│   ├── viewer.html         # projection window
│   ├── assets/  fonts/  i18n/
│   ├── css/                # compiled styles (+ .min)
│   ├── scss/               # _variables, _mixins, _fonts, _reset, _utilities, components/
│   ├── templates/          # synth card / tab / note-range, quickstart guide
│   └── js/
│       ├── main.js
│       └── audio/  core/  image/  mirror/  session/  synth/
└── src-tauri/
    ├── Cargo.toml
    ├── tauri.conf.json
    └── src/
        ├── main.rs  lib.rs  state.rs  error.rs
        ├── config.rs  session.rs  image_processing.rs
        ├── synth.rs  metronome.rs  midi.rs  updater.rs
        └── fsutil.rs  gate.rs  locks.rs  zone.rs  recovery.rs
```

The backend exposes Tauri commands to load and adjust images, manage synthesizers (zones, playback, MIDI, mode, tempo, note lengths, ranges, scales…), drive the metronome, persist the configuration and sessions, and check/install updates.

## License
GNU GPL v3 — free to use, modify and redistribute, provided derivative works are also published under GPLv3 with their sources. See [LICENSE](LICENSE).
