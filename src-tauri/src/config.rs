use jsonc_parser::cst::{CstInputValue, CstNode, CstObject, CstRootNode};
use jsonc_parser::{parse_to_serde_value, ParseOptions};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::error::{err, AppError};
use crate::locks::MutexExt;
use crate::metronome::{ClockMode, MetronomeState};
use crate::state::{AccentLevels, PlayPatternEvent, SynthConfig, SynthState, TimeSignature};

/// Hard cap on the longest side of any image held by the app (import,
/// session load, transform results): beyond it the grid rendering and the
/// IPC payloads exhaust memory. `max_image_size = 0` is capped to it too.
pub const MAX_IMAGE_SIDE: u32 = 8192;

/// Schema version of the persisted configuration. Bumped when a one-time
/// migration must run on files written by an older build (see
/// [`migrate_config`]). Files written before the field existed read as 0.
pub const CONFIG_VERSION: u32 = 4;

/// Default bounds of the three note-range filters, in MIDI note numbers.
pub const DEFAULT_NOTE_RANGE_BOUNDS: [(u8, u8); 3] = [(21, 47), (48, 71), (72, 108)];

/// Default palette offered for the synthesizers.
fn default_synth_colors() -> Vec<String> {
    [
        "#ff2f2f", "#ff8c00", "#ffc300", "#b6f000", "#00e884", "#00d5b8", "#432fff", "#7d2fd4",
        "#b42fd4", "#ea2bd9", "#ff2f92", "#ff2f5d",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// One scale offered in the per-synth scale selects. Hand-editable in the
/// config file: the display name, the semitone offsets from the tonic
/// chosen in the UI (0 = tonic, values 0–11) and whether it appears in the
/// menus. The array order is the menu order.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct ScaleEntry {
    pub name: String,
    #[serde(deserialize_with = "crate::state::deserialize_notes")]
    pub notes: Vec<u8>,
    pub enabled: bool,
}

impl Default for ScaleEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            notes: Vec::new(),
            enabled: true,
        }
    }
}

impl ScaleEntry {
    /// Normalizes a hand-edited entry: notes outside 0–11 are dropped, then
    /// sorted and deduplicated; an empty name or note list makes the entry
    /// unusable (it is dropped from the config).
    fn sanitized(&self) -> Option<Self> {
        let mut notes: Vec<u8> = self.notes.iter().copied().filter(|n| *n < 12).collect();
        notes.sort_unstable();
        notes.dedup();
        let name: String = self.name.trim().chars().take(64).collect();
        if name.is_empty() || notes.is_empty() {
            return None;
        }
        Some(Self {
            name,
            notes,
            enabled: self.enabled,
        })
    }
}

/// All built-in scales, in canonical order — the default `scales`.
fn default_scales() -> Vec<ScaleEntry> {
    crate::state::builtin_scales()
        .into_iter()
        .map(|(_, scale)| ScaleEntry {
            name: scale.name,
            notes: scale.notes,
            enabled: true,
        })
        .collect()
}

/// Commented JSONC skeleton written when the config file is created or
/// rewritten from scratch. Every top-level key of [`AppConfig`] must appear
/// here (a test enforces it) so the generated file documents the whole
/// configuration. The values are placeholders: [`render_config`] replaces
/// them with the live configuration while keeping the comments in place.
const CONFIG_TEMPLATE: &str = r##"// Wysiwyl — global configuration
// Edit the values and save: once this file has been opened from the gear
// button, the app watches it and reloads it live. Comments (// and /* */)
// are allowed and are preserved when the app saves the file.
{
  // Longest side allowed for imported images, in pixels; larger originals
  // are downscaled. 0 = capped to 8192.
  "max_image_size": 0,

  // Metronome tempo used at startup (20-300).
  "default_bpm": 0,

  // Clock source: "auto", "off", "input" or "master".
  // "input" follows the clock of clock_source.
  "clock_mode": "auto",

  // Time signature: "4/4", "7/8", ... or any "n/d"
  // (n = 1-16, d = 1, 2, 4, 8 or 16).
  "time_signature": "4/4",

  // Velocity multipliers (percent) of the four accent levels.
  // 100 = neutral; the result is clamped to 1-127.
  "accent_levels": {
    "off": 0,
    "weak": 0,
    "normal": 0,
    "strong": 0
  },

  // MIDI input port followed when clock_mode is "input".
  // null = none.
  "clock_source": null,

  // Template applied to every newly created synthesizer.
  // It holds the same settings as a synth card (mode, ranges, scale,
  // note lengths, MIDI routing, ...); prefer the app's "save as default
  // template" action when possible.
  "default_synth": {},

  // Bounds (low, high) of the three note-range filters, in MIDI note
  // numbers: bass, medium, treble. Hand-edited values are clamped to
  // 0-127 and swapped if inverted.
  "note_range_bounds": [[0, 0], [0, 0], [0, 0]],

  // Colors offered for the synthesizers, as "#rrggbb" hex strings.
  // Invalid entries are dropped; an empty list restores the defaults.
  "synth_colors": [],

  // Scales offered in the synth scale menus, in display order.
  // Each entry has:
  //   name    - display name (free text, unique)
  //   notes   - semitone offsets from the selected tonic
  //             (0 = tonic, values 0-11)
  //   enabled - true shows it in the menus; false keeps it in the file
  //             but hides it (existing synths keep their own copy)
  "scales": [],

  // Accumulated scroll deltas needed for one increment when a continuous
  // scroll device hovers a value field (1-2000; higher = less sensitive).
  "wheel_trackpad_threshold": 0,

  // Minimum note duration in pizzicato mode, in ms (0-1000).
  "pizzicato_gate_ms": 0,

  // How far ahead of the sound the playback cursor, the metronome beat
  // display and the synth play-pattern step are drawn, in ms
  // (0-500; 0 = they follow the sound exactly).
  "cursor_lead_ms": 0,

  // Depth of the zone/silence undo history (1-500).
  "undo_depth": 0,

  // Version of the app for which the quickstart guide was dismissed with
  // its "don't show at startup" checkbox. Empty = the guide opens at the
  // next launch; an older version also brings it back once. Managed by the
  // app: edit it to "" to see the guide again at the next start.
  "quickstart_dismissed_version": "",

  // Internal schema version, managed automatically. Do not edit.
  "config_version": 0
}"##;

/// Converts a JSON value into the CST input type used by the editor.
fn cst_input(value: &serde_json::Value) -> CstInputValue {
    match value {
        serde_json::Value::Null => CstInputValue::Null,
        serde_json::Value::Bool(value) => CstInputValue::Bool(*value),
        serde_json::Value::Number(value) => CstInputValue::Number(value.to_string()),
        serde_json::Value::String(value) => CstInputValue::String(value.clone()),
        serde_json::Value::Array(values) => {
            CstInputValue::Array(values.iter().map(cst_input).collect())
        }
        serde_json::Value::Object(values) => CstInputValue::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), cst_input(value)))
                .collect(),
        ),
    }
}

/// True when the CST contains at least one comment anywhere.
fn node_has_comments(node: &CstNode) -> bool {
    node.is_comment() || node.children().iter().any(node_has_comments)
}

/// Renders the fully commented config from the template, replacing every
/// placeholder value with the live configuration. Comments are kept.
fn render_config(config: &AppConfig) -> String {
    let root = CstRootNode::parse(CONFIG_TEMPLATE, &jsonc_options())
        .expect("the embedded config template must be valid JSONC");
    let object = root.object_value_or_set();
    if let Ok(serde_json::Value::Object(values)) = serde_json::to_value(config) {
        for (key, value) in values {
            // These two are rendered below in their natural field order:
            // serde_json's value map sorts object keys alphabetically.
            if key == "scales" || key == "accent_levels" {
                continue;
            }
            match object.get(&key) {
                Some(property) => property.set_value(cst_input(&value)),
                None => {
                    object.append(&key, cst_input(&value));
                }
            }
        }
    }
    if let Some(property) = object.get("accent_levels") {
        property.set_value(CstInputValue::Object(vec![
            (
                "off".to_string(),
                CstInputValue::from(config.accent_levels.off as u64),
            ),
            (
                "weak".to_string(),
                CstInputValue::from(config.accent_levels.weak as u64),
            ),
            (
                "normal".to_string(),
                CstInputValue::from(config.accent_levels.normal as u64),
            ),
            (
                "strong".to_string(),
                CstInputValue::from(config.accent_levels.strong as u64),
            ),
        ]));
    }
    if let Some(property) = object.get("scales") {
        property.set_value(CstInputValue::Array(
            config
                .scales
                .iter()
                .map(|entry| {
                    CstInputValue::Object(vec![
                        (
                            "name".to_string(),
                            CstInputValue::String(entry.name.clone()),
                        ),
                        (
                            "notes".to_string(),
                            CstInputValue::Array(
                                entry
                                    .notes
                                    .iter()
                                    .map(|note| CstInputValue::from(*note as u64))
                                    .collect(),
                            ),
                        ),
                        ("enabled".to_string(), CstInputValue::Bool(entry.enabled)),
                    ])
                })
                .collect(),
        ));
    }
    root.to_string()
}

/// Updates an existing CST object from `new`, without replacing values that
/// did not change. Nested objects are updated property by property so the
/// comments around untouched fields survive.
fn sync_cst_object(object: &CstObject, old: &serde_json::Value, new: &serde_json::Value) {
    let (Some(old_object), Some(new_object)) = (old.as_object(), new.as_object()) else {
        return;
    };
    for (key, new_value) in new_object {
        let old_value = old_object.get(key);
        if old_value == Some(new_value) {
            continue;
        }
        let Some(property) = object.get(key) else {
            object.append(key, cst_input(new_value));
            continue;
        };
        if old_value.is_some_and(|value| value.is_object()) && new_value.is_object() {
            if let (Some(child), Some(old_value)) = (property.object_value(), old_value) {
                sync_cst_object(&child, old_value, new_value);
                continue;
            }
        }
        property.set_value(cst_input(new_value));
    }
}

/// Updates a commented config file in place, preserving its comments and
/// formatting. Returns None when the text has no comments (callers then
/// render the fully annotated template) or cannot be parsed as an object.
fn update_config_text(existing: &str, config: &AppConfig) -> Option<String> {
    let root = CstRootNode::parse(existing, &jsonc_options()).ok()?;
    let root_node = CstNode::from(root.clone());
    if !node_has_comments(&root_node) {
        return None;
    }
    let new_value = serde_json::to_value(config).ok()?;
    let object = root.object_value()?;
    let old_value = object.to_serde_value()?;
    sync_cst_object(&object, &old_value, &new_value);
    Some(root.to_string())
}

pub(crate) fn is_valid_hex_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(|c| c.is_ascii_hexdigit())
}

/// Global application configuration, persisted as JSON in the app config
/// directory. Missing or corrupt fields fall back to their default.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AppConfig {
    /// Longest side allowed for imported images; larger originals are
    /// downscaled on import. 0 = capped to `MAX_IMAGE_SIDE`.
    pub max_image_size: u32,
    /// Metronome tempo used at startup.
    pub default_bpm: u32,
    /// Clock source of the metronome (see `ClockMode`): `auto` follows any
    /// incoming MIDI clock, `off` runs on the internal tempo only, `input`
    /// follows the clock of one chosen input port, `master` broadcasts a
    /// MIDI clock to every output port while playing.
    pub clock_mode: ClockMode,
    /// Time signature of the metronome: the accent cycle's frame. Defines how
    /// many beats make a bar (one accent slot per beat, i.e. the length of
    /// every synth's accent cycle) and the note value of one beat.
    pub time_signature: TimeSignature,
    /// Velocity multipliers (in percent) of the four accent levels
    /// (off/strong/normal/weak), hand-editable here. A played step's velocity
    /// is scaled by the percentage of the level sitting at its position in the
    /// accent cycle, then clamped to 1–127. 100 = neutral.
    pub accent_levels: AccentLevels,
    /// Input port name the clock sync follows when `clock_mode` is
    /// `input`. Stored as reported by the MIDI input listeners.
    pub clock_source: Option<String>,
    /// Template applied to every newly created synthesizer.
    pub default_synth: SynthConfig,
    /// Bounds (low, high), in MIDI note numbers, of the three note-range
    /// filters (bass, medium, treble). Hand-edited values are sanitized on
    /// load: swapped if inverted, clamped to 0–127.
    pub note_range_bounds: [(u8, u8); 3],
    /// Colors offered for the synthesizers, "#rrggbb" hex strings. Invalid
    /// entries are dropped on load; an empty list falls back to the default
    /// palette.
    pub synth_colors: Vec<String>,
    /// Scales offered in the per-synth scale selects, in display order.
    /// Each entry holds the display name, the notes as semitone offsets
    /// from the tonic (0–11) and whether it appears in the menus. Hand-edited
    /// entries are sanitized on load (notes sorted/deduplicated, invalid
    /// entries dropped) and the first entry of a duplicated name wins.
    pub scales: Vec<ScaleEntry>,
    /// Accumulated scroll deltas needed for one increment when a
    /// continuous scroll device (trackpad, free-spin wheel) hovers a
    /// value input (BPM, sliders, synth volume). Higher = less
    /// sensitive. A discrete mouse-wheel notch always applies exactly
    /// one increment, whatever this value. Hand-edited values are
    /// clamped to 1–2000 on load.
    pub wheel_trackpad_threshold: u32,
    /// Minimum duration (ms) of a note in the pizzicato articulation
    /// (`note_sustain = false`): the Note Off is delayed by that much
    /// instead of being sent in the same packet as the Note On. This lets
    /// instruments whose envelope needs time to rise (most software synths)
    /// produce an audible pluck. 0 restores the historical behavior (the
    /// Note Off is immediate and the instrument's release shapes the tail).
    /// Hand-edited values are clamped to 0–1000 on load.
    pub pizzicato_gate_ms: u32,
    /// How far ahead of the sound the playback cursor, the metronome beat
    /// display and the synth play-pattern step are drawn, in ms (the lead of
    /// the `synth-pixel-upcoming` / `metronome-upcoming` announcements). 0
    /// restores the historical behavior (they follow the sound exactly).
    /// Hand-edited values are clamped to 0–500 on load; the frontend further
    /// caps the lead at 90 % of the current step so it never anticipates more
    /// than one step.
    pub cursor_lead_ms: u32,
    /// Depth of the undo/redo history for zone and silence edits (number
    /// of steps kept). Hand-edited values are clamped to 1–500 on load.
    pub undo_depth: u32,
    /// Version of the app whose quickstart guide the user asked not to see
    /// at startup again ("Don't show at startup" checkbox). Empty = never
    /// dismissed, so the guide opens at the next launch. A version different
    /// from the running one (i.e. after an update) shows the guide once more.
    /// Written by the app itself (`set_quickstart_dismissed_version`).
    pub quickstart_dismissed_version: String,
    /// Schema version of the file (see [`CONFIG_VERSION`]). Absent in files
    /// written before it existed: the field-level default reads them as 0,
    /// so the one-time migrations run once and are then recorded here.
    #[serde(default)]
    pub config_version: u32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            max_image_size: 2048,
            default_bpm: 120,
            clock_mode: ClockMode::Auto,
            clock_source: None,
            time_signature: TimeSignature::FourFour,
            accent_levels: AccentLevels::default(),
            default_synth: SynthConfig::default(),
            note_range_bounds: DEFAULT_NOTE_RANGE_BOUNDS,
            synth_colors: default_synth_colors(),
            scales: default_scales(),
            wheel_trackpad_threshold: 100,
            pizzicato_gate_ms: 40,
            cursor_lead_ms: 40,
            undo_depth: 25,
            quickstart_dismissed_version: String::new(),
            config_version: CONFIG_VERSION,
        }
    }
}

impl AppConfig {
    /// Clamps hand-edited values into shape.
    fn sanitize(&mut self) {
        // Clock mode: "input" is meaningless without a source port, and a
        // source is meaningless in any other mode
        if matches!(self.clock_mode, ClockMode::Input)
            && !self
                .clock_source
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            self.clock_mode = ClockMode::Auto;
        }
        if !matches!(self.clock_mode, ClockMode::Input) {
            self.clock_source = None;
        } else {
            self.clock_source = self.clock_source.as_deref().map(|s| s.trim().to_string());
        }
        for (lo, hi) in self.note_range_bounds.iter_mut() {
            let l = (*lo).min(*hi);
            let h = (*lo).max(*hi);
            *lo = l.min(127);
            *hi = h.min(127);
        }
        // Time signature: numerator 1–16, denominator snapped to a power of
        // two up to 16 (a hand-edited file may hold anything)
        self.time_signature = self.time_signature.sanitized();
        // Accent levels: a percentage multiplier, capped at 200 (a stronger
        // boost is clamped by the velocity ceiling anyway)
        self.accent_levels.off = self.accent_levels.off.min(200);
        self.accent_levels.weak = self.accent_levels.weak.min(200);
        self.accent_levels.normal = self.accent_levels.normal.min(200);
        self.accent_levels.strong = self.accent_levels.strong.min(200);
        self.synth_colors.retain(|c| is_valid_hex_color(c));
        if self.synth_colors.is_empty() {
            self.synth_colors = default_synth_colors();
        }
        // Scales: drop unusable entries (empty name or notes), normalize the
        // note lists and keep the first entry of each name, in display order
        let mut seen_names: Vec<String> = Vec::new();
        let mut scales: Vec<ScaleEntry> = Vec::new();
        for entry in self.scales.drain(..) {
            if let Some(entry) = entry.sanitized() {
                if seen_names.contains(&entry.name) {
                    continue;
                }
                seen_names.push(entry.name.clone());
                scales.push(entry);
            }
        }
        self.scales = scales;
        // Trackpad scroll feel: keep the threshold in a usable range
        self.wheel_trackpad_threshold = self.wheel_trackpad_threshold.clamp(1, 2000);
        // Pizzicato gate: at most one second, 0 = immediate Note Off
        self.pizzicato_gate_ms = self.pizzicato_gate_ms.min(1000);
        // Cursor lead: at most half a second, 0 = the cursor follows the sound
        self.cursor_lead_ms = self.cursor_lead_ms.min(500);
        // Undo history depth: at least one step, capped to stay reasonable
        self.undo_depth = self.undo_depth.clamp(1, 500);
        // Dismissed quickstart version: a version string, trimmed and kept
        // short (it is only ever compared to the running version)
        self.quickstart_dismissed_version = self
            .quickstart_dismissed_version
            .trim()
            .chars()
            .take(64)
            .collect();
        // Startup tempo: the metronome's range (a 0 or a huge value would
        // stall or spin the metronome thread)
        self.default_bpm = self.default_bpm.clamp(20, 300);
        // Imported image size: 0 is kept (capped to MAX_IMAGE_SIDE at use),
        // otherwise clamped to a usable range up to MAX_IMAGE_SIDE (memory)
        if self.max_image_size != 0 {
            self.max_image_size = self.max_image_size.clamp(16, MAX_IMAGE_SIDE);
        }
        self.clock_source = self
            .clock_source
            .take()
            .map(|s| s.chars().take(256).collect());
        // The default synth template gets the same bounds as the commands
        self.default_synth = self.default_synth.sanitized();
        // ... and, when its scale name exists in the config, the current
        // definition of that scale: scales are identified by name, so a
        // template must not keep stale notes after a config edit. A
        // renamed/removed scale keeps the template's own copy.
        if let Some(entry) = self
            .scales
            .iter()
            .find(|entry| entry.name == self.default_synth.scale.name)
        {
            self.default_synth.scale.notes = entry.notes.clone();
        }
    }
}

/// Managed state holding the loaded configuration.
pub struct ConfigState {
    pub config: std::sync::Mutex<AppConfig>,
    /// mtime of the config file (ns since the Unix epoch) at the app's last
    /// read or write, or 0 when unknown. The watcher only reloads a file
    /// whose mtime differs, so the app's own saves never trigger a reload.
    pub known_mtime: AtomicU64,
    /// Whether the config file watcher has been started (on first open of
    /// the file through the UI). Guards against spawning it twice.
    pub watcher_started: AtomicBool,
}

fn config_path(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_config_dir().ok()?;
    Some(dir.join("config.json"))
}

/// mtime of `path` in nanoseconds since the Unix epoch, or None when the
/// file is missing or its timestamp cannot be read.
fn file_mtime_ns(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos() as u64)
}

/// mtime of the app's config file, if it exists.
fn config_mtime_ns(app: &AppHandle) -> Option<u64> {
    file_mtime_ns(&config_path(app)?)
}

/// Runs the one-time configuration migrations up to [`CONFIG_VERSION`],
/// reading the file's schema version from the raw JSON (`from_version`).
/// `raw` is the parsed file, used to read fields that no longer exist in
/// [`AppConfig`] (the legacy `enabled_scales`). Returns true when the config
/// changed and must be written back.
///
/// Migrations are keyed on the version, never on the current values, so a
/// setting deliberately chosen after the migration is never overwritten.
fn migrate_config(config: &mut AppConfig, from_version: u32, raw: &serde_json::Value) -> bool {
    if from_version >= CONFIG_VERSION {
        config.config_version = CONFIG_VERSION;
        return false;
    }
    // v3: `enabled_scales` (a list of built-in ids) became `scales` (a list
    // of full definitions). Only files without the new field are converted;
    // the old list chooses which built-in scales start enabled.
    if from_version < 3 && raw.get("scales").is_none() {
        let legacy = raw.get("enabled_scales").and_then(|v| v.as_array());
        let enabled_ids: Vec<&str> = legacy
            .map(|ids| ids.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        config.scales = crate::state::builtin_scales()
            .into_iter()
            .map(|(id, scale)| {
                // A file that predates the field has every scale enabled;
                // otherwise mirror the old list. Chromatic was always forced
                // in by the old sanitizer, so keep it enabled once.
                let enabled = legacy.is_none() || id == "chromatic" || enabled_ids.contains(&id);
                ScaleEntry {
                    name: scale.name,
                    notes: scale.notes,
                    enabled,
                }
            })
            .collect();
    }
    // v4: the config file is JSONC and is generated with comments. The data
    // is unchanged; `save_config` notices that a pre-v4 file has no comments
    // and rewrites it from the annotated template.
    config.config_version = CONFIG_VERSION;
    true
}

/// Recursively checks that every object field present in the serialized
/// config also exists in the raw JSON (arrays and leaves are accepted
/// as-is). Used to detect a config file written by an older version of
/// the app, so the new fields can be materialized in the file.
fn covers_fields(raw: &serde_json::Value, full: &serde_json::Value) -> bool {
    match (raw, full) {
        (serde_json::Value::Object(r), serde_json::Value::Object(f)) => {
            f.iter().all(|(k, v)| match r.get(k) {
                Some(rv) => covers_fields(rv, v),
                None => false,
            })
        }
        _ => true,
    }
}

/// Loads the configuration from the app config directory, falling back to
/// the defaults if the file is missing or unreadable. Fields absent from
/// the file (e.g. added by a newer version) are materialized in it with
/// their default value, so the user always sees every configurable value.
///
/// A file that fails to parse is preserved: it is copied aside as
/// `config.json.bak` (a later save writes the defaults over
/// `config.json`, the user's hand edits must not be lost with it).
/// Individual fields of the wrong type fall back to their default instead
/// of discarding the whole file.
pub fn load_config(app: &AppHandle) -> AppConfig {
    let Some(path) = config_path(app) else {
        return AppConfig::default();
    };
    let Ok(content) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    match parse_config(&content) {
        Some((mut config, complete)) => {
            config.sanitize();
            let raw = parse_jsonc_value(&content).unwrap_or_default();
            // The file's schema version drives the one-time migrations: a
            // file written before the field existed reads as 0. Reading it
            // from the raw JSON keeps this correct on both parse paths.
            let from_version = raw
                .get("config_version")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let migrated = migrate_config(&mut config, from_version, &raw);
            let full = serde_json::to_value(&config).unwrap_or_default();
            if !complete || !covers_fields(&raw, &full) || migrated {
                if !complete {
                    backup_config(&path);
                }
                save_config(app, &config);
            }
            config
        }
        None => {
            // Not even valid JSON: keep it aside, run on the defaults
            backup_config(&path);
            AppConfig::default()
        }
    }
}

/// Parsing options for the config file: JSON plus `//` / `/* */` comments
/// and trailing commas, without the other loose extensions of JSON5
/// (unquoted keys, single quotes, hexadecimal numbers, ...).
fn jsonc_options() -> ParseOptions {
    ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        allow_loose_object_property_names: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    }
}

/// Parses a JSONC document (comments allowed) into a plain JSON value.
fn parse_jsonc_value(content: &str) -> Option<serde_json::Value> {
    parse_to_serde_value(content, &jsonc_options()).ok()
}

/// Parses a config file leniently: a valid JSONC object whose fields do
/// not all deserialize keeps the valid ones (each invalid field falls back
/// to its default). Returns the config and whether every field was valid;
/// None when the content is not a JSON object at all.
fn parse_config(content: &str) -> Option<(AppConfig, bool)> {
    if let Ok(config) = parse_to_serde_value::<AppConfig>(content, &jsonc_options()) {
        return Some((config, true));
    }
    let raw = parse_jsonc_value(content)?;
    let raw = raw.as_object()?;
    let mut merged = serde_json::to_value(AppConfig::default()).ok()?;
    let target = merged.as_object_mut()?;
    for (key, value) in raw {
        if !target.contains_key(key) {
            continue;
        }
        // Accept the field only if the config still parses with it
        let previous = target.insert(key.clone(), value.clone());
        let candidate = serde_json::Value::Object(target.clone());
        if serde_json::from_value::<AppConfig>(candidate).is_err() {
            match previous {
                Some(v) => target.insert(key.clone(), v),
                None => target.remove(key),
            };
        }
    }
    let config = serde_json::from_value(merged).ok()?;
    Some((config, false))
}

/// Copies a config file aside as `<name>.bak` before it gets rewritten.
fn backup_config(path: &std::path::Path) {
    let backup = path.with_extension("json.bak");
    if let Err(e) = fs::copy(path, &backup) {
        eprintln!("Unable to back up the config file: {e}");
    } else {
        eprintln!(
            "Invalid config file: kept a copy as {}",
            backup.to_string_lossy()
        );
    }
}

/// Persists the configuration atomically, creating the config directory if
/// needed. An existing JSONC file keeps its comments and formatting; a
/// missing or comment-less file is written from the annotated template.
/// A write failure is not fatal (the app keeps running with the
/// in-memory configuration) but it is reported on stderr. Never call it
/// while holding the config lock (clone the config first): the metronome
/// reads the config on every wake.
pub fn save_config(app: &AppHandle, config: &AppConfig) {
    let Some(path) = config_path(app) else { return };
    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            eprintln!("Unable to create the config directory: {e}");
            return;
        }
    }
    // Preserve the user's comments and formatting when the existing file
    // already has some; otherwise write the fully annotated template (first
    // creation, older uncommented file, or migration).
    let text = fs::read_to_string(&path)
        .ok()
        .and_then(|existing| update_config_text(&existing, config))
        .unwrap_or_else(|| render_config(config));
    if let Err(e) = crate::fsutil::write_atomic(&path, text.as_bytes()) {
        eprintln!("Unable to save the config file: {e}");
    } else if let Some(mtime) = file_mtime_ns(&path) {
        // Record our own write so the watcher does not treat it as an
        // external change (see `start_config_watcher`).
        if let Some(state) = app.try_state::<ConfigState>() {
            state.known_mtime.store(mtime, Ordering::Relaxed);
        }
    }
}

/// Opens the configuration file in the system's default text editor. The
/// file is created with the current in-memory configuration if it doesn't
/// exist yet, so the user always has something to look at. Once opened, the
/// file is watched (see `start_config_watcher`): hand-edits saved in the
/// editor are reloaded live.
#[tauri::command]
pub fn open_config_file(app: AppHandle, state: State<'_, ConfigState>) -> Result<(), AppError> {
    let path = config_path(&app).ok_or_else(|| err("config_unavailable"))?;
    if !path.exists() {
        let config = state.config.lock_safe().clone();
        save_config(&app, &config);
    }
    tauri_plugin_opener::open_path(&path, None::<&str>)
        .map_err(|e| err("open_config_failed").with_param("details", e))?;
    start_config_watcher(app.clone());
    Ok(())
}

/// Interval of the config file watcher.
const CONFIG_WATCH_INTERVAL: Duration = Duration::from_secs(1);

/// Starts the config file watcher (once): every `CONFIG_WATCH_INTERVAL` it
/// compares the config file's mtime to the last known one and, when the file
/// was saved externally (a hand-edit in the editor opened from the UI),
/// reloads it live. The in-memory config is replaced, the metronome's clock
/// mode is re-applied (the tempo is left to the UI), and a `config-reloaded`
/// event carries the new config to the frontend. The app's own saves refresh
/// the known mtime (see `save_config`), so they never trigger a reload.
///
/// Called from `open_config_file`: the watcher only runs once the user has
/// opened the file. A second call is a no-op.
pub fn start_config_watcher(app: AppHandle) {
    {
        let state = app.state::<ConfigState>();
        if state
            .watcher_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return; // already watching
        }
        // Baseline: only a save after this point is an external change.
        if let Some(mtime) = config_mtime_ns(&app) {
            state.known_mtime.store(mtime, Ordering::Relaxed);
        }
    }
    let spawned = thread::Builder::new()
        .name("wysiwyl-config-watch".into())
        .spawn(move || loop {
            thread::sleep(CONFIG_WATCH_INTERVAL);
            let Some(mtime) = config_mtime_ns(&app) else {
                continue; // file missing or timestamp unreadable
            };
            let state = app.state::<ConfigState>();
            if mtime == state.known_mtime.load(Ordering::Relaxed) {
                continue;
            }
            let Some(path) = config_path(&app) else {
                continue;
            };
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            // Record the mtime before applying: a broken (partially saved)
            // file is not retried on every tick, and the next save bumps the
            // mtime again.
            state.known_mtime.store(mtime, Ordering::Relaxed);
            let Some((mut config, _)) = parse_config(&content) else {
                eprintln!("Config file is not valid JSON: reload skipped");
                continue;
            };
            config.sanitize();
            let raw = parse_jsonc_value(&content).unwrap_or_default();
            let from_version = raw
                .get("config_version")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let migrated = migrate_config(&mut config, from_version, &raw);
            // Replace the in-memory config (the metronome reads it live on
            // every wake), then re-apply only what is not read live.
            let old_numerator = state.config.lock_safe().time_signature.numerator();
            {
                let mut current = state.config.lock_safe();
                *current = config.clone();
            }
            if migrated {
                // Persist the upgraded file (legacy fields included),
                // refreshing the known mtime so this write is not reloaded.
                save_config(&app, &config);
            }
            app.state::<MetronomeState>()
                .apply_clock_mode(config.clock_mode, config.clock_source.clone());
            // The UI applies the new signature first (it normalizes the play
            // patterns against it), then the remapped patterns arrive.
            let _ = app.emit("config-reloaded", config.clone());
            // A numerator change remaps the synths' play patterns on the
            // backend side (the source of truth) and tells the UI.
            let new_numerator = config.time_signature.numerator();
            if old_numerator != new_numerator {
                let synth_state = app.state::<SynthState>();
                let changed = {
                    let mut synths = synth_state.synths.lock_safe();
                    crate::synth::remap_play_patterns(&mut synths, old_numerator, new_numerator)
                };
                for (id, pattern) in changed {
                    let _ = app.emit("synth-play-pattern", PlayPatternEvent { id, pattern });
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("Failed to start the config watcher: {e}");
    }
}

#[tauri::command]
pub fn get_config(state: State<'_, ConfigState>) -> AppConfig {
    state.config.lock_safe().clone()
}

/// Sets the metronome's time signature (the accent grid's frame) and
/// persists it in the config file so it is restored on the next launch.
/// The metronome thread reads it live through its per-wake config snapshot.
/// A numerator change also remaps every synth's play pattern (section by
/// section, on the backend — the source of truth) and pushes the result to
/// the UI through `synth-play-pattern`.
#[tauri::command]
pub fn set_time_signature(
    app: AppHandle,
    time_signature: TimeSignature,
    state: State<'_, ConfigState>,
    synth_state: State<'_, SynthState>,
) {
    let (snapshot, old_numerator, new_numerator) = {
        let mut config = state.config.lock_safe();
        let old_numerator = config.time_signature.numerator();
        config.time_signature = time_signature;
        let new_numerator = config.time_signature.numerator();
        (config.clone(), old_numerator, new_numerator)
    };
    save_config(&app, &snapshot);

    if old_numerator != new_numerator {
        let changed = {
            let mut synths = synth_state.synths.lock_safe();
            crate::synth::remap_play_patterns(&mut synths, old_numerator, new_numerator)
        };
        for (id, pattern) in changed {
            let _ = app.emit("synth-play-pattern", PlayPatternEvent { id, pattern });
        }
    }
}

/// Saves the current settings of an existing synthesizer as the default
/// template applied to every newly created synthesizer.
#[tauri::command]
pub fn set_default_synth_from(
    app: AppHandle,
    id: u32,
    synth_state: State<'_, crate::state::SynthState>,
    config_state: State<'_, ConfigState>,
) -> Result<(), AppError> {
    let template = {
        let synths = synth_state.synths.lock_safe();
        let synth = synths
            .get(&id)
            .ok_or_else(|| err("synth_not_found").with_param("id", id))?;
        SynthConfig::from_synth(synth)
    };
    let snapshot = {
        let mut config = config_state.config.lock_safe();
        config.default_synth = template;
        config.clone()
    };
    save_config(&app, &snapshot);
    Ok(())
}

/// Records the app version whose quickstart guide the user asked not to see
/// at startup again, and persists it in the config file. `version = None`
/// clears the key (the guide shows again at the next launch). The frontend
/// sends its own version, so the check stays a plain string comparison with
/// the version read from the Tauri app API.
#[tauri::command]
pub fn set_quickstart_dismissed_version(
    app: AppHandle,
    version: Option<String>,
    state: State<'_, ConfigState>,
) {
    let snapshot = {
        let mut config = state.config.lock_safe();
        config.quickstart_dismissed_version = version.unwrap_or_default();
        config.clone()
    };
    save_config(&app, &snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_fields_detects_missing_top_level_field() {
        // A file written before note_range_bounds / synth_colors existed
        let raw: serde_json::Value =
            serde_json::from_str(r#"{ "max_image_size": 2048, "default_bpm": 120 }"#).unwrap();
        let full = serde_json::to_value(AppConfig::default()).unwrap();
        assert!(!covers_fields(&raw, &full));

        let raw: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&AppConfig::default()).unwrap()).unwrap();
        assert!(covers_fields(&raw, &full));
    }

    #[test]
    fn covers_fields_detects_missing_nested_field() {
        let mut raw: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&AppConfig::default()).unwrap()).unwrap();
        raw["default_synth"]
            .as_object_mut()
            .unwrap()
            .remove("velocity_min");
        let full = serde_json::to_value(AppConfig::default()).unwrap();
        assert!(!covers_fields(&raw, &full));
    }

    #[test]
    fn quickstart_dismissed_version_defaults_to_empty_and_is_documented() {
        // A file written before the guide existed must read as "never
        // dismissed" (the guide opens) and be completed on load.
        let raw: serde_json::Value = serde_json::from_str(r#"{ "default_bpm": 120 }"#).unwrap();
        let config: AppConfig = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(config.quickstart_dismissed_version, "");
        let full = serde_json::to_value(AppConfig::default()).unwrap();
        assert!(!covers_fields(&raw, &full));

        // The dismissed version is a plain string compared to the running one
        let config = AppConfig {
            quickstart_dismissed_version: "2.23.6".to_string(),
            ..AppConfig::default()
        };
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(value["quickstart_dismissed_version"], "2.23.6");
    }

    #[test]
    fn sanitize_trims_the_dismissed_quickstart_version() {
        let mut config = AppConfig {
            quickstart_dismissed_version: format!("  {}  ", "9".repeat(80)),
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.quickstart_dismissed_version, "9".repeat(64));

        let mut config = AppConfig {
            quickstart_dismissed_version: "   ".to_string(),
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.quickstart_dismissed_version, "");
    }

    #[test]
    fn sanitize_fixes_bounds_and_colors() {
        let mut config = AppConfig {
            note_range_bounds: [(47, 21), (200, 130), (72, 108)],
            synth_colors: vec![
                "red".to_string(),     // invalid: dropped
                "#3498db".to_string(), // valid
                "#123abc".to_string(), // valid
            ],
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.note_range_bounds, [(21, 47), (127, 127), (72, 108)]);
        assert_eq!(
            config.synth_colors,
            vec!["#3498db".to_string(), "#123abc".to_string()]
        );

        // An empty list falls back to the default palette
        config.synth_colors = vec![];
        config.sanitize();
        assert_eq!(config.synth_colors, default_synth_colors());
    }

    #[test]
    fn sanitize_clamps_pizzicato_gate() {
        let mut config = AppConfig {
            pizzicato_gate_ms: 5000,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.pizzicato_gate_ms, 1000);

        // 0 is valid: the historical immediate Note Off
        let mut config = AppConfig {
            pizzicato_gate_ms: 0,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.pizzicato_gate_ms, 0);

        // The default is a usable minimum gate
        assert_eq!(AppConfig::default().pizzicato_gate_ms, 40);
    }

    #[test]
    fn sanitize_clamps_cursor_lead() {
        let mut config = AppConfig {
            cursor_lead_ms: 5000,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.cursor_lead_ms, 500);

        // 0 is valid: the historical behavior (cursor on the played pixel)
        let mut config = AppConfig {
            cursor_lead_ms: 0,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.cursor_lead_ms, 0);

        // The default is a small, safe anticipation
        assert_eq!(AppConfig::default().cursor_lead_ms, 40);
    }

    #[test]
    fn sanitize_normalizes_the_scale_list() {
        let mut config = AppConfig {
            scales: vec![
                ScaleEntry {
                    name: "  Major  ".to_string(),
                    notes: vec![11, 7, 4, 2, 0, 4, 12],
                    enabled: true,
                },
                // Duplicate name: dropped (the first wins)
                ScaleEntry {
                    name: "Major".to_string(),
                    notes: vec![0, 1],
                    enabled: false,
                },
                // Empty name: dropped
                ScaleEntry {
                    name: "   ".to_string(),
                    notes: vec![0],
                    enabled: true,
                },
                // No usable note: dropped
                ScaleEntry {
                    name: "Broken".to_string(),
                    notes: vec![12, 42],
                    enabled: true,
                },
                ScaleEntry {
                    name: "Custom".to_string(),
                    notes: vec![0, 3, 7],
                    enabled: false,
                },
            ],
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(
            config.scales,
            vec![
                ScaleEntry {
                    name: "Major".to_string(),
                    notes: vec![0, 2, 4, 7, 11],
                    enabled: true,
                },
                ScaleEntry {
                    name: "Custom".to_string(),
                    notes: vec![0, 3, 7],
                    enabled: false,
                },
            ]
        );
    }

    #[test]
    fn sanitize_syncs_the_default_template_scale_by_name() {
        let mut config = AppConfig {
            scales: vec![ScaleEntry {
                name: "Mine".to_string(),
                notes: vec![0, 1, 6],
                enabled: true,
            }],
            ..AppConfig::default()
        };
        config.default_synth.scale = crate::state::Scale {
            name: "Mine".to_string(),
            notes: vec![0, 2, 4],
        };
        config.sanitize();
        assert_eq!(config.default_synth.scale.notes, vec![0, 1, 6]);

        // A scale name absent from the config keeps the template's copy
        config.default_synth.scale = crate::state::Scale {
            name: "Removed".to_string(),
            notes: vec![0, 2, 4],
        };
        config.sanitize();
        assert_eq!(config.default_synth.scale.notes, vec![0, 2, 4]);
    }

    #[test]
    fn config_without_scales_loads_them_all() {
        // A file written before the field existed: every scale is enabled
        let json = r##"{
            "max_image_size": 2048,
            "default_bpm": 120,
            "default_synth": {},
            "note_range_bounds": [[21, 47], [48, 71], [72, 108]],
            "synth_colors": ["#3498db"]
        }"##;
        let config: AppConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.scales, default_scales());
    }

    #[test]
    fn scale_accepts_legacy_ids_and_full_definitions() {
        let legacy: crate::state::Scale = serde_json::from_str(r#""minorPentatonic""#).unwrap();
        assert_eq!(legacy.name, "Minor pentatonic");
        assert_eq!(legacy.notes, vec![0, 3, 5, 7, 10]);

        let full: crate::state::Scale =
            serde_json::from_str(r#"{ "name": " Mine ", "notes": [7, 3, 0, 3] }"#).unwrap();
        assert_eq!(full.name, "Mine");
        assert_eq!(full.notes, vec![0, 3, 7]);

        // Round trip in the new object form
        let value = serde_json::to_value(&full).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "name": "Mine", "notes": [0, 3, 7] })
        );
    }

    #[test]
    fn scales_serialize_with_name_notes_and_enabled() {
        // The wire format the frontend reads from get_config/config-reloaded
        let value = serde_json::to_value(AppConfig::default()).unwrap();
        let scales = value["scales"].as_array().expect("scales array");
        assert_eq!(scales.len(), 14);
        assert_eq!(scales[0]["name"], "Chromatic");
        assert_eq!(
            scales[0]["notes"],
            serde_json::json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11])
        );
        assert_eq!(scales[0]["enabled"], true);
        // The default synth carries a full scale definition too
        assert!(value["default_synth"]["scale"]["name"].is_string());
        assert!(value["default_synth"]["scale"]["notes"].is_array());
    }

    #[test]
    fn scales_deserialize_from_hand_edited_entries() {
        let config: AppConfig = serde_json::from_str(
            r#"{
                "scales": [
                    { "name": "Mine", "notes": [0, 1, 6], "enabled": false },
                    { "name": "Default on", "notes": [0, 4, 7] },
                    { "name": "Filtered", "notes": [-3, 0, 12, 7] }
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(
            config.scales,
            vec![
                ScaleEntry {
                    name: "Mine".to_string(),
                    notes: vec![0, 1, 6],
                    enabled: false,
                },
                ScaleEntry {
                    name: "Default on".to_string(),
                    notes: vec![0, 4, 7],
                    enabled: true,
                },
                ScaleEntry {
                    name: "Filtered".to_string(),
                    notes: vec![0, 7],
                    enabled: true,
                },
            ]
        );
    }

    #[test]
    fn config_without_clock_mode_defaults_to_auto() {
        // A file written before the field existed: the historical
        // opportunistic sync
        let json = r##"{
            "max_image_size": 2048,
            "default_bpm": 120,
            "default_synth": {},
            "note_range_bounds": [[21, 47], [48, 71], [72, 108]],
            "synth_colors": ["#3498db"]
        }"##;
        let config: AppConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.clock_mode, ClockMode::Auto);
        assert_eq!(config.clock_source, None);
    }

    #[test]
    fn clock_mode_serializes_snake_case() {
        // The config file stays hand-editable: "master", not "Master"
        assert_eq!(
            serde_json::to_value(AppConfig {
                clock_mode: ClockMode::Master,
                ..AppConfig::default()
            })
            .unwrap()["clock_mode"],
            serde_json::json!("master")
        );
        let config: AppConfig =
            serde_json::from_str(r##"{ "clock_mode": "input", "clock_source": "Wysiwyl" }"##)
                .unwrap();
        assert_eq!(config.clock_mode, ClockMode::Input);
        assert_eq!(config.clock_source.as_deref(), Some("Wysiwyl"));
    }

    #[test]
    fn sanitize_fixes_the_clock_mode() {
        // "input" without a source port: meaningless, falls back to Auto
        let mut config = AppConfig {
            clock_mode: ClockMode::Input,
            clock_source: None,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.clock_mode, ClockMode::Auto);
        assert_eq!(config.clock_source, None);

        // Same with an empty source string
        let mut config = AppConfig {
            clock_mode: ClockMode::Input,
            clock_source: Some("   ".to_string()),
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.clock_mode, ClockMode::Auto);

        // "input" with a source: kept
        let mut config = AppConfig {
            clock_mode: ClockMode::Input,
            clock_source: Some("Wysiwyl".to_string()),
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.clock_mode, ClockMode::Input);
        assert_eq!(config.clock_source.as_deref(), Some("Wysiwyl"));

        // A source in any other mode: dropped
        let mut config = AppConfig {
            clock_mode: ClockMode::Off,
            clock_source: Some("Wysiwyl".to_string()),
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.clock_source, None);
    }

    #[test]
    fn config_without_wheel_trackpad_threshold_defaults_to_100() {
        // A file written before the field existed
        let json = r##"{
            "max_image_size": 2048,
            "default_bpm": 120,
            "default_synth": {},
            "note_range_bounds": [[21, 47], [48, 71], [72, 108]],
            "synth_colors": ["#3498db"]
        }"##;
        let config: AppConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.wheel_trackpad_threshold, 100);
    }

    #[test]
    fn sanitize_clamps_wheel_trackpad_threshold() {
        let mut config = AppConfig {
            wheel_trackpad_threshold: 0,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.wheel_trackpad_threshold, 1);

        let mut config = AppConfig {
            wheel_trackpad_threshold: 100_000,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.wheel_trackpad_threshold, 2000);
    }

    #[test]
    fn config_without_undo_depth_defaults_to_25() {
        // A file written before the field existed
        let json = r##"{
            "max_image_size": 2048,
            "default_bpm": 120,
            "default_synth": {},
            "note_range_bounds": [[21, 47], [48, 71], [72, 108]],
            "synth_colors": ["#3498db"]
        }"##;
        let config: AppConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.undo_depth, 25);
        assert_eq!(AppConfig::default().undo_depth, 25);
    }

    #[test]
    fn sanitize_clamps_bpm_image_size_and_the_default_synth() {
        let mut config = AppConfig {
            default_bpm: 9000,
            max_image_size: 100_000,
            ..AppConfig::default()
        };
        config.default_synth.channel = 40;
        config.default_synth.tempo_ratio = 0.66;
        config.sanitize();
        assert_eq!(config.default_bpm, 300);
        assert_eq!(config.max_image_size, MAX_IMAGE_SIDE);
        assert_eq!(config.default_synth.channel, 15);
        assert_eq!(config.default_synth.tempo_ratio, 2.0 / 3.0);

        let mut config = AppConfig {
            default_bpm: 0,
            max_image_size: 0, // 0 is kept (capped to MAX_IMAGE_SIDE at use)
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.default_bpm, 20);
        assert_eq!(config.max_image_size, 0);
    }

    #[test]
    fn a_field_of_the_wrong_type_only_resets_that_field() {
        let json = r##"{
            "default_bpm": "fast",
            "undo_depth": 42,
            "clock_mode": "nonsense"
        }"##;
        let (config, complete) = parse_config(json).unwrap();
        assert!(!complete);
        assert_eq!(config.default_bpm, AppConfig::default().default_bpm);
        assert_eq!(config.clock_mode, ClockMode::Auto);
        // The valid fields survive
        assert_eq!(config.undo_depth, 42);
        // Not JSON at all: nothing to salvage
        assert!(parse_config("{ not json").is_none());
        // A clean file is complete
        let (_, complete) = parse_config(r#"{ "undo_depth": 3 }"#).unwrap();
        assert!(complete);
    }

    #[test]
    fn sanitize_clamps_undo_depth() {
        let mut config = AppConfig {
            undo_depth: 0,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.undo_depth, 1);

        let mut config = AppConfig {
            undo_depth: 10_000,
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.undo_depth, 500);
    }

    #[test]
    fn migrate_config_is_a_no_op_at_the_current_version() {
        // Once migrated, a deliberate value must not be touched again
        let mut config = AppConfig {
            undo_depth: 42,
            ..AppConfig::default()
        };
        assert!(!migrate_config(
            &mut config,
            CONFIG_VERSION,
            &serde_json::Value::Null
        ));
        assert_eq!(config.undo_depth, 42);
    }

    #[test]
    fn migrate_config_converts_the_legacy_enabled_scales() {
        // v2 files listed built-in ids: the new list keeps the same choices,
        // with Chromatic still enabled (the old sanitizer forced it in)
        let raw = serde_json::json!({
            "config_version": 2,
            "enabled_scales": ["major", "blues"],
        });
        let mut config = AppConfig::default();
        assert!(migrate_config(&mut config, 2, &raw));
        assert_eq!(config.config_version, CONFIG_VERSION);
        let enabled: Vec<&str> = config
            .scales
            .iter()
            .filter(|entry| entry.enabled)
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(enabled, vec!["Chromatic", "Major", "Blues"]);
        assert!(config
            .scales
            .iter()
            .any(|entry| entry.name == "Dorian" && !entry.enabled));

        // A file without the legacy field keeps every scale enabled
        let mut config = AppConfig::default();
        assert!(migrate_config(&mut config, 2, &serde_json::json!({})));
        assert!(config.scales.iter().all(|entry| entry.enabled));
        assert_eq!(config.scales.len(), default_scales().len());
    }

    #[test]
    fn legacy_config_round_trips_to_the_new_scales_format() {
        // End-to-end (minus file I/O) on a file written by the previous build
        let content = r#"{
            "config_version": 2,
            "enabled_scales": ["major", "blues"],
            "default_synth": { "scale": "blues", "scale_root": 9 }
        }"#;
        let (mut config, _) = parse_config(content).unwrap();
        config.sanitize();
        assert_eq!(config.default_synth.scale.name, "Blues");
        assert_eq!(config.default_synth.scale.notes, vec![0, 3, 5, 6, 7, 10]);

        let raw: serde_json::Value = serde_json::from_str(content).unwrap();
        let from_version = raw["config_version"].as_u64().unwrap() as u32;
        assert!(migrate_config(&mut config, from_version, &raw));

        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(value["config_version"], CONFIG_VERSION);
        assert!(value.get("enabled_scales").is_none());
        assert_eq!(value["default_synth"]["scale"]["name"], "Blues");
        let enabled: Vec<&str> = value["scales"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["enabled"] == true)
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(enabled, vec!["Chromatic", "Major", "Blues"]);
    }

    #[test]
    fn config_template_covers_every_top_level_key() {
        // The annotated template must document every field, otherwise a
        // newly added setting would appear in the file without a comment.
        let template: serde_json::Value =
            parse_to_serde_value(CONFIG_TEMPLATE, &jsonc_options()).unwrap();
        let full = serde_json::to_value(AppConfig::default()).unwrap();
        let template = template.as_object().unwrap();
        let full = full.as_object().unwrap();
        assert_eq!(template.len(), full.len());
        for key in full.keys() {
            assert!(template.contains_key(key), "missing comment for {key}");
        }
    }

    #[test]
    fn render_config_is_commented_and_round_trips() {
        let config = AppConfig::default();
        let text = render_config(&config);
        assert!(text.contains("// Wysiwyl"));
        assert!(text.contains("// Scales offered"));
        assert!(text.contains("\"max_image_size\""));
        assert!(text.contains("\"scales\""));
        let scales = &text[text.find("\"scales\": [").unwrap()..];
        let name = scales.find("\"name\"").unwrap();
        let notes = scales.find("\"notes\"").unwrap();
        let enabled = scales.find("\"enabled\"").unwrap();
        assert!(
            name < notes && notes < enabled,
            "scale fields keep their natural order"
        );
        let parsed: AppConfig = parse_to_serde_value(&text, &jsonc_options()).unwrap();
        assert_eq!(
            serde_json::to_value(parsed).unwrap(),
            serde_json::to_value(&config).unwrap()
        );
    }

    #[test]
    fn update_config_text_preserves_comments_and_unknown_keys() {
        let existing = r#"{
  // Keep this comment
  "default_bpm": 120,
  "default_synth": {
    // Keep the synth comment
    "velocity_min": 0,
    "velocity_max": 127
  },
  "undo_depth": 25,
  "custom_user_key": true
}"#;
        let config = AppConfig {
            default_bpm: 90,
            default_synth: SynthConfig {
                velocity_min: 10,
                ..SynthConfig::default()
            },
            ..AppConfig::default()
        };

        let text = update_config_text(existing, &config).expect("commented file is merged");
        assert!(text.contains("// Keep this comment"));
        assert!(text.contains("// Keep the synth comment"));
        assert!(text.contains("\"default_bpm\": 90"));
        assert!(text.contains("\"velocity_min\": 10"));
        assert!(text.contains("\"custom_user_key\": true"));
        assert!(text.contains("\"scales\""));

        let parsed: AppConfig = parse_to_serde_value(&text, &jsonc_options()).unwrap();
        assert_eq!(parsed.default_bpm, 90);
        assert_eq!(parsed.default_synth.velocity_min, 10);
    }

    #[test]
    fn update_config_text_keeps_the_rendered_comments() {
        let rendered = render_config(&AppConfig::default());
        let modified = AppConfig {
            default_bpm: 90,
            ..AppConfig::default()
        };
        let updated = update_config_text(&rendered, &modified).expect("rendered file is merged");
        assert!(updated.contains("// Wysiwyl"));
        assert!(updated.contains("// Metronome tempo used at startup"));
        assert!(updated.contains("\"default_bpm\": 90"));
        let parsed: AppConfig = parse_to_serde_value(&updated, &jsonc_options()).unwrap();
        assert_eq!(parsed.default_bpm, 90);
    }

    #[test]
    fn update_config_text_leaves_uncommented_files_to_the_template() {
        // An older, comment-less file is fully rewritten with comments.
        assert!(update_config_text(r#"{ "default_bpm": 120 }"#, &AppConfig::default()).is_none());
    }

    #[test]
    fn parse_config_accepts_jsonc_comments_and_trailing_commas() {
        let content = r#"{
          // Line comment
          "default_bpm": 90, /* block comment */
          "undo_depth": 10,
        }"#;
        let (config, complete) = parse_config(content).unwrap();
        assert!(complete);
        assert_eq!(config.default_bpm, 90);
        assert_eq!(config.undo_depth, 10);
    }

    #[test]
    fn migrate_config_v4_requests_a_commented_rewrite() {
        let mut config = AppConfig {
            config_version: 3,
            ..AppConfig::default()
        };
        assert!(migrate_config(&mut config, 3, &serde_json::json!({})));
        assert_eq!(config.config_version, CONFIG_VERSION);
    }

    #[test]
    fn config_version_defaults_to_zero_when_absent() {
        // A file written before the field existed has no config_version:
        // the field-level default must read it as 0 so the migration runs
        let config: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.config_version, 0);
    }

    #[test]
    fn config_without_time_signature_defaults_to_four_four() {
        // A file written before the field existed
        let config: AppConfig = serde_json::from_str(r#"{ "default_bpm": 120 }"#).unwrap();
        assert_eq!(config.time_signature, TimeSignature::FourFour);
        assert_eq!(config.accent_levels.strong, 120);
        assert_eq!(config.accent_levels.off, 100);
    }

    #[test]
    fn time_signature_serializes_as_a_fraction() {
        let value = serde_json::to_value(AppConfig {
            time_signature: TimeSignature::SevenEight,
            ..AppConfig::default()
        })
        .unwrap();
        assert_eq!(value["time_signature"], serde_json::json!("7/8"));
        let config: AppConfig = serde_json::from_str(r#"{ "time_signature": "6/8" }"#).unwrap();
        assert_eq!(config.time_signature, TimeSignature::SixEight);
    }

    #[test]
    fn sanitize_clamps_accent_levels() {
        let mut config = AppConfig {
            accent_levels: AccentLevels {
                off: 100,
                weak: 70,
                normal: 85,
                strong: 255,
            },
            ..AppConfig::default()
        };
        config.sanitize();
        assert_eq!(config.accent_levels.strong, 200);
        assert_eq!(config.accent_levels.weak, 70);
    }

    #[test]
    fn default_config_serializes_the_time_signature_and_accent_levels() {
        let value = serde_json::to_value(AppConfig::default()).unwrap();
        assert!(value.get("time_signature").is_some());
        assert!(value.get("accent_levels").is_some());
    }

    #[test]
    fn file_mtime_ns_tracks_existing_and_missing_files() {
        let dir = std::env::temp_dir().join(format!("wysiwyl-config-mtime-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // Missing file: no timestamp
        assert_eq!(file_mtime_ns(&path), None);

        // Existing file: a timestamp; a later write does not go backwards
        fs::write(&path, b"first").unwrap();
        let first = file_mtime_ns(&path).expect("existing file has an mtime");
        thread::sleep(Duration::from_millis(20));
        fs::write(&path, b"second").unwrap();
        let second = file_mtime_ns(&path).expect("rewritten file has an mtime");
        assert!(second >= first);

        fs::remove_dir_all(&dir).unwrap();
    }
}
