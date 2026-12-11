# AGENTS.md

Guidance for AI coding agents working on Wysiwyl ("What You See Is What You Listen"), a Tauri 2 desktop app that turns an image into real-time MIDI music: the pixel grid is scanned by one or more synthesizers, hue maps to pitch and brightness to rhythm.

Read this before changing code. When in doubt, follow the patterns already present in the surrounding files.

## Stack

- **Backend**: Rust 2021 in `src-tauri/` — image processing, app state, real-time MIDI, config/session persistence.
- **Frontend**: plain HTML/SCSS/JS in `src/` — no framework, no bundler, no npm runtime dependencies.
- **Tests**: Node's built-in test runner for JS (`tests/*.test.js`), `cargo test` for Rust (inline `#[cfg(test)]` modules).
- **Docs**: bilingual — `README.md` (English) and `README.fr.md` (French).

## Commands

Run from the repository root unless noted.

- `npm test` — all JS tests. Node 26 is used in CI. No `npm install` is needed: the tests import local ES modules and Node built-ins only.
- `cd src-tauri && cargo test` — Rust tests.
- `cd src-tauri && cargo fmt --check` — formatting gate (CI).
- `cd src-tauri && cargo clippy --all-targets -- -D warnings` — lint gate (CI).
- `cd src && sass scss/styles.scss:css/styles.css scss/mirror.scss:css/mirror.css` — rebuild the committed CSS after any SCSS change.
- `cargo tauri dev` / `cargo tauri build` — run/build the app; heavy, only when the task truly requires it.

CI (`.github/workflows/ci.yml`) runs the JS tests, `cargo fmt --check`, `cargo clippy` and `cargo test` on changes under `src/`, `src-tauri/`, `tests/`, `package.json` or the workflows.

If a required tool is missing, report it instead of installing global tooling.

## Architecture map

- `src/main.js` — frontend entry point; loads templates, wires modules, owns the app lifecycle.
- `src/js/core/` — state stores and event bus (`state.js`), i18n, templates loader, shortcuts, focus policy, geometry, timing, modal, drag-value.
- `src/js/image/` — image editor adjustments, LFOs, zoom.
- `src/js/synth/` — synth model/cards, selection and zones, history, menus, scenes, cursor lead.
- `src/js/audio/` — metronome, stepper (value dragging), metronome lead.
- `src/js/mirror/` — projection window: view, effects, controls.
- `src/js/session/` — session save/load helpers.
- `src/templates/*.html` — dynamic markup, loaded by `core/templates.js` and cloned by `main.js`.
- `src/i18n/en.json`, `src/i18n/fr.json` — all user-facing strings and backend error messages.
- `src-tauri/src/lib.rs` — Tauri setup and `generate_handler!` command registration.
- `src-tauri/src/config.rs` — JSONC config file (generated with one comment per key, comments preserved on save, hot-reloaded from the app config dir as `config.json`).
- `src-tauri/src/session.rs` — self-contained `.wysiwyl` session format.
- `src-tauri/src/state.rs`, `synth.rs`, `metronome.rs`, `midi.rs`, `image_processing.rs`, `zone.rs` — the rest of the backend.

## Conventions

### Frontend

- Keep it vanilla: no framework, bundler, or new dependency without a strong reason.
- `id`s are `querySelector` hooks only; CSS never targets an id. Repeated elements use classes and `data-synth-id`.
- Styling: utility classes (`_utilities.scss`, loaded last) + one component file per area (`scss/components/`) + shared shapes as placeholders (`_placeholders.scss`, loaded with the foundations) + runtime state classes (`.hidden`, `.active`, `.locked`…). The `@use` order in `styles.scss` is the cascade — do not reorder casually. A large area may continue in adjacent files loaded right after it (`_synth-card` → `_synth-notes`, `_synth-velocity`, `_synth-info`).
- Reuse the tokens of `_variables.scss` (type scale, z-index ladder, semantic colors and their `-solid` fill variants, radii, transitions) instead of literals.
- Visibility goes through the shared `.hidden` utility toggled from JS; SCSS does not hide a live element with `display: none` behind a component-specific state class. The persistent folds are the documented exception — the synth accordion (`.synth-block:not(.active)`), the scenes panel (`.scenes-panel.collapsed`) and the info section (`.synth-info-section.collapsed`): they carry display state remembered across runs, not the live visibility `.hidden` governs.
- Semantic colors: blue = active, red = playing / destructive confirmation, green = transient confirmation.
- Dynamic markup belongs in `src/templates/*.html`, not string-built in JS.
- **Never edit `src/css/*.css` by hand**: they are compiled from SCSS and committed. Regenerate with the `sass` command above. `*.min.css` is untracked — leave it alone.

### Internationalization

- Every user-visible string must exist in **both** `en.json` and `fr.json`, with identical keys.
- Every backend error code created with `err("code")` must appear under `errors` in both locale files; `tests/ipc-contract.test.js` enforces this.

### Frontend ↔ backend IPC

- Every new Tauri command must be registered in `generate_handler!` in `src-tauri/src/lib.rs`.
- Frontend `invoke('<command>', { ... })` keys must match the Rust parameter names in camelCase (Tauri maps `snake_case` params to `camelCase` keys).
- Every event emitted with `emit(...)` must have a matching `listen(...)` in the frontend.
- `tests/ipc-contract.test.js` statically checks commands, argument keys, error translations and events — keep it green.

### Rust

- Keep comments and doc comments in English; run `cargo fmt`.
- Config schema: the file is JSONC with a comment per key. If you change the schema, bump `CONFIG_VERSION` in `config.rs` and add the migration in `migrate_config`; never drop users' comments.
- Session format: `SESSION_VERSION` in `session.rs`. Bump it only for incompatible format changes (older files are rejected with a clear error).
- Use `serde` defaults for new optional config fields so older files keep loading.
- No new crate without a strong reason.

### Tests

- JS tests use `node:test` and `node:assert/strict`, live in `tests/*.test.js`, and mirror the module they cover.
- Rust tests are inline `#[cfg(test)]` modules next to the code.
- Add or update tests with behavior changes; don't weaken assertions to make a change pass.

### Commits

- **Never create a commit unless the user explicitly asks for one.** Leave changes in the working tree and report what was done; committing is a separate, requested action.
- Write commit subjects in **English** with Conventional Commits, e.g. `feat(synth): add scenes`, `fix(midi): resend the program`, `chore(release): bump to 2.23.0`. (The existing history is mostly French; new commits are English from now on.)
- Reuse existing scopes: `synth`, `image`, `mirror`, `metronome`, `midi`, `config`, `ui`, `session`, `scenes`, `lfo`, `clock`, `i18n`, `ipc`, `ci`, `release`…

### Documentation

- Update **both** `README.md` and `README.fr.md` for any user-facing change, and keep the two versions in sync.
- The version lives in `package.json` and `src-tauri/Cargo.toml`; keep them aligned.

### Hygiene

- Do not commit build artifacts (`target/`, `node_modules/`, `dist/`), `.DS_Store`, or `*.min.css`.
- Keep diffs focused; do not reformat unrelated code.

## Definition of done

- `npm test` and `cargo test` pass.
- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` are clean when Rust was touched.
- CSS regenerated with `sass` when SCSS was touched.
- Strings added to both locales; READMEs updated for user-facing changes.
- No generated file edited by hand.
