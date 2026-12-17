use image::DynamicImage;
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::locks::MutexExt;

/// Mode used to translate pixels into notes.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum SynthMode {
    Monophonic,
    Polyphonic,
}

/// Mapping of the hue to the monophonic note. `Linear` is the historical
/// behaviour: the hue is rescaled continuously across the allowed range.
/// The sector modes split the hue circle into one equal sector per scale
/// degree (starting on the tonic) and pick the successive octaves of that
/// degree inside each sector, low to high or high to low.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum NoteMapping {
    /// Historical mapping: the pitch rises continuously across the range.
    #[default]
    Linear,
    /// One sector per scale degree; octaves ascend with the hue.
    SectorsAscending,
    /// One sector per scale degree; octaves descend with the hue.
    SectorsDescending,
}

/// Launch quantization of the synthesizers: a single global setting (never
/// per synth) deciding when a synth that has just been started plays its
/// first pixel. `Off` starts at once, `Beat` waits for the next beat of the
/// metronome and `Bar` for the next downbeat (beat 1 of the measure). The
/// measure is the global time signature's. Saved with the session, not the
/// config file.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum LaunchQuantize {
    /// Start immediately, on the metronome's next wake.
    Off,
    /// Start on the next beat of the metronome.
    #[default]
    Beat,
    /// Start on the next downbeat (beat 1 of the measure).
    Bar,
}

/// Playback state of a synthesizer as exposed to the UI: `Stopped`, `Armed`
/// (waiting for its launch boundary, the play button blinks) or `Playing`.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum SynthPlaybackState {
    Stopped,
    Armed,
    Playing,
}

/// Payload of the `synth-state` event: the playback state of one synth, so
/// the frontend reflects it (armed = blinking play button) instead of
/// guessing the timing.
#[derive(Serialize, Clone)]
pub struct SynthStateEvent {
    pub id: u32,
    pub state: SynthPlaybackState,
}

/// Payload of the `synth-play-pattern` event: the pattern of one synth after
/// an external change (a numerator change remaps every pattern on the
/// backend side, the source of truth), so the UI can redraw its grid.
#[derive(Serialize, Clone)]
pub struct PlayPatternEvent {
    pub id: u32,
    pub pattern: PlayPattern,
}

/// Selection zone model: exact connected components of grid cells
/// (see the `zone` module). A synth's selection is a list of disjoint
/// connected zones; empty = nothing selected.
pub use crate::zone::{RowRun, Zone};

/// Musical note length a pixel can be played as, in the synth's own beats:
/// Whole = 4 beats, Half = 2, Quarter = 1, Eighth = 0.5, Sixteenth = 0.25.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum NoteLength {
    Whole,
    Half,
    Quarter,
    Eighth,
    Sixteenth,
}

impl NoteLength {
    /// Position of the length on the binary scale, shortest first (0 =
    /// sixteenth … 4 = whole). The enum carries no natural order; this is the
    /// ranking used to pick the shortest enabled length, which doubles as the
    /// play pattern's default step length.
    fn rank(self) -> u8 {
        match self {
            NoteLength::Sixteenth => 0,
            NoteLength::Eighth => 1,
            NoteLength::Quarter => 2,
            NoteLength::Half => 3,
            NoteLength::Whole => 4,
        }
    }
}

/// Direction in which the playhead travels over the pixel sequence. The
/// sequence is built accordingly: line by line for the horizontal
/// directions, column by column for the vertical ones, and a spiral
/// (clockwise or counterclockwise, from the zone's top-left corner
/// toward its center) for the two spiral directions.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub enum ReadingDirection {
    LeftToRight,
    RightToLeft,
    TopToBottom,
    BottomToTop,
    Spiral,
    SpiralReverse,
}

/// Built-in scales: legacy id (the value the old `Scale` enum serialized
/// to, still accepted when reading old files), display name and semitone
/// offsets from the tonic, in canonical order. The config file starts from
/// this list; from then on the user's own `scales` array is authoritative.
pub const BUILTIN_SCALES: &[(&str, &str, &[u8])] = &[
    (
        "chromatic",
        "Chromatic",
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    ),
    ("major", "Major", &[0, 2, 4, 5, 7, 9, 11]),
    ("naturalMinor", "Natural minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("harmonicMinor", "Harmonic minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("melodicMinor", "Melodic minor", &[0, 2, 3, 5, 7, 9, 11]),
    ("majorPentatonic", "Major pentatonic", &[0, 2, 4, 7, 9]),
    ("minorPentatonic", "Minor pentatonic", &[0, 3, 5, 7, 10]),
    ("blues", "Blues", &[0, 3, 5, 6, 7, 10]),
    ("dorian", "Dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("phrygian", "Phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    ("lydian", "Lydian", &[0, 2, 4, 6, 7, 9, 11]),
    ("mixolydian", "Mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("locrian", "Locrian", &[0, 1, 3, 5, 6, 8, 10]),
    ("wholeTone", "Whole tone", &[0, 2, 4, 6, 8, 10]),
];

/// Musical scale the derived notes are quantized to: each raw note is
/// snapped to the nearest degree of the scale that stays within the
/// enabled note ranges. `notes` are semitone offsets from the selected
/// tonic (0–11); a scale holding all twelve is Chromatic and means no
/// quantization at all — every semitone is allowed, the historical
/// behavior. Scales are user data: they live in the config file (name,
/// notes, enabled) and are copied into each synth/session so a saved
/// document keeps its sound when the config changes.
#[derive(Clone, PartialEq, Eq, Serialize, Debug)]
pub struct Scale {
    pub name: String,
    pub notes: Vec<u8>,
}

impl Scale {
    /// The "no quantization" scale: all twelve semitones.
    pub fn chromatic() -> Self {
        Self {
            name: "Chromatic".to_string(),
            notes: (0..12).collect(),
        }
    }

    /// A copy with hand-edited values brought into shape: notes outside
    /// 0–11 are dropped, then the list is sorted and deduplicated; an empty
    /// name becomes "Custom" and an empty note list falls back to Chromatic
    /// (no quantization rather than a synth that can never produce a note).
    pub fn sanitized(&self) -> Self {
        let mut notes: Vec<u8> = self.notes.iter().copied().filter(|n| *n < 12).collect();
        notes.sort_unstable();
        notes.dedup();
        let name = self.name.trim();
        let name = if name.is_empty() {
            "Custom".to_string()
        } else {
            name.chars().take(64).collect()
        };
        if notes.is_empty() {
            return Self {
                name,
                notes: (0..12).collect(),
            };
        }
        Self { name, notes }
    }

    /// True when every semitone is allowed (no quantization).
    pub fn is_chromatic(&self) -> bool {
        self.notes.len() == 12
    }
}

impl Default for Scale {
    fn default() -> Self {
        Self::chromatic()
    }
}

/// The built-in scales, legacy id included, in canonical order. Used to
/// seed the config file and to read old sessions/config files.
pub fn builtin_scales() -> Vec<(&'static str, Scale)> {
    BUILTIN_SCALES
        .iter()
        .map(|(id, name, notes)| {
            (
                *id,
                Scale {
                    name: (*name).to_string(),
                    notes: notes.to_vec(),
                },
            )
        })
        .collect()
}

/// Resolves a legacy scale id (the old enum's serialized value).
pub fn builtin_scale(id: &str) -> Option<Scale> {
    builtin_scales()
        .into_iter()
        .find(|(legacy_id, _)| *legacy_id == id)
        .map(|(_, scale)| scale)
}

/// Reads a hand-edited note list leniently: integers outside 0–11 (negative
/// values included) are dropped instead of rejecting the whole scale.
pub fn deserialize_notes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    let values = Vec::<i64>::deserialize(deserializer)?;
    Ok(values
        .into_iter()
        .filter_map(|note| u8::try_from(note).ok())
        .filter(|note| *note < 12)
        .collect())
}

/// Reads either a legacy id string (`"blues"`, sessions and config files
/// written before scales became user data) or a full definition
/// (`{ "name": "...", "notes": [...] }`).
impl<'de> Deserialize<'de> for Scale {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum ScaleRepr {
            Legacy(String),
            Full {
                name: String,
                #[serde(deserialize_with = "deserialize_notes")]
                notes: Vec<u8>,
            },
        }
        match ScaleRepr::deserialize(deserializer)? {
            ScaleRepr::Legacy(id) => builtin_scale(&id)
                .map(|scale| scale.sanitized())
                .ok_or_else(|| de::Error::custom(format!("unknown scale: {id:?}"))),
            ScaleRepr::Full { name, notes } => Ok(Scale { name, notes }.sanitized()),
        }
    }
}

/// Time signature of the metronome: the frame the accent cycle is sized
/// against. It defines the numerator (beats per bar, 1–16, i.e. one accent
/// slot per beat) and the denominator (note value of one beat: 1, 2, 4, 8 or
/// 16). The common meters are named variants; any other combination within the
/// bounds is held by `Custom`. Serialized as a `"n/d"` string, so a config
/// file keeps `"4/4"` and accepts `"13/16"`, and a legacy string still parses.
///
/// The denominator is capped at 16 because the engine counts in wakes
/// (1/12 of a quarter note): a beat unit divides evenly down to a sixteenth
/// (3 wakes), while a thirty-second would need 1.5 wake.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TimeSignature {
    #[default]
    FourFour,
    ThreeFour,
    TwoFour,
    SixEight,
    FiveFour,
    SevenEight,
    NineEight,
    TwelveEight,
    FiveEight,
    TwoTwo,
    /// Any other numerator/denominator within the allowed bounds.
    Custom {
        numerator: u8,
        denominator: u8,
    },
}

/// Denominators offered by the UI and accepted from a hand-edited file:
/// powers of two up to 16, the largest beat unit the wake grid divides
/// exactly.
pub const TIME_SIGNATURE_DENOMINATORS: [u8; 5] = [1, 2, 4, 8, 16];

/// Highest numerator (beats per bar) the accent grid supports: one slot per
/// beat, and the pattern is a fixed `[AccentLevel; 16]`.
pub const TIME_SIGNATURE_MAX_NUMERATOR: u8 = 16;

impl TimeSignature {
    /// Beats per bar (the numerator): the number of accent slots.
    pub fn numerator(self) -> usize {
        match self {
            TimeSignature::FourFour => 4,
            TimeSignature::ThreeFour => 3,
            TimeSignature::TwoFour => 2,
            TimeSignature::SixEight => 6,
            TimeSignature::FiveFour => 5,
            TimeSignature::SevenEight => 7,
            TimeSignature::NineEight => 9,
            TimeSignature::TwelveEight => 12,
            TimeSignature::FiveEight => 5,
            TimeSignature::TwoTwo => 2,
            TimeSignature::Custom { numerator, .. } => numerator as usize,
        }
    }

    /// Note value of one beat unit (the denominator).
    pub fn denominator(self) -> usize {
        match self {
            TimeSignature::FourFour
            | TimeSignature::ThreeFour
            | TimeSignature::TwoFour
            | TimeSignature::FiveFour => 4,
            TimeSignature::SixEight
            | TimeSignature::SevenEight
            | TimeSignature::NineEight
            | TimeSignature::TwelveEight
            | TimeSignature::FiveEight => 8,
            TimeSignature::TwoTwo => 2,
            TimeSignature::Custom { denominator, .. } => denominator as usize,
        }
    }

    /// Builds a signature from raw parts, sanitizing them: the numerator is
    /// clamped to 1–16 and the denominator snapped to the nearest allowed
    /// value (ties to the lower). A combination matching a named meter
    /// returns that variant, so equality with the presets holds.
    pub fn from_parts(numerator: u8, denominator: u8) -> Self {
        let numerator = numerator.clamp(1, TIME_SIGNATURE_MAX_NUMERATOR);
        let denominator = TIME_SIGNATURE_DENOMINATORS
            .iter()
            .copied()
            .min_by_key(|&d| (d as i32 - denominator as i32).abs())
            .unwrap_or(4);
        match (numerator, denominator) {
            (4, 4) => TimeSignature::FourFour,
            (3, 4) => TimeSignature::ThreeFour,
            (2, 4) => TimeSignature::TwoFour,
            (6, 8) => TimeSignature::SixEight,
            (5, 4) => TimeSignature::FiveFour,
            (7, 8) => TimeSignature::SevenEight,
            (9, 8) => TimeSignature::NineEight,
            (12, 8) => TimeSignature::TwelveEight,
            (5, 8) => TimeSignature::FiveEight,
            (2, 2) => TimeSignature::TwoTwo,
            _ => TimeSignature::Custom {
                numerator,
                denominator,
            },
        }
    }

    /// A copy with the parts brought into the allowed bounds.
    pub fn sanitized(self) -> Self {
        TimeSignature::from_parts(self.numerator() as u8, self.denominator() as u8)
    }

    /// Default accent pattern: the downbeat is strong, the secondary pulses
    /// (every third beat in a compound meter, every other beat otherwise)
    /// normal, and the remaining beats weak. Padded to 16 slots; the entries
    /// past `numerator` are unused.
    pub fn default_accent_pattern(self) -> [AccentLevel; 16] {
        let mut pattern = [AccentLevel::Off; 16];
        let group = if self.denominator() == 8 && self.numerator().is_multiple_of(3) {
            3
        } else {
            2
        };
        for (i, slot) in pattern.iter_mut().enumerate().take(self.numerator()) {
            *slot = if i == 0 {
                AccentLevel::Strong
            } else if i % group == 0 {
                AccentLevel::Normal
            } else {
                AccentLevel::Weak
            };
        }
        pattern
    }
}

/// Serialized as a `"n/d"` string: the config file stays terse and
/// hand-editable (`"4/4"`, `"13/16"`) whatever the variant.
impl Serialize for TimeSignature {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{}/{}", self.numerator(), self.denominator()))
    }
}

/// Reads a `"n/d"` string (the legacy `"4/4"` form included) and sanitizes
/// it, so a hand-edited file can never carry an out-of-range signature.
impl<'de> Deserialize<'de> for TimeSignature {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        let (n, d) = value
            .split_once('/')
            .ok_or_else(|| de::Error::custom(format!("invalid time signature: {value:?}")))?;
        let numerator = n.trim().parse::<u8>().map_err(|_| {
            de::Error::custom(format!("invalid time signature numerator: {value:?}"))
        })?;
        let denominator = d.trim().parse::<u8>().map_err(|_| {
            de::Error::custom(format!("invalid time signature denominator: {value:?}"))
        })?;
        Ok(TimeSignature::from_parts(numerator, denominator))
    }
}

/// Discrete accent level of one slot of a measure: a per-beat velocity
/// scaling chosen by the user. The percentage each level maps to is global
/// and hand-editable (`AppConfig::accent_levels`), so a level can be
/// retuned without touching the synths.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum AccentLevel {
    /// No accent: the pixel's natural velocity is used unchanged.
    Off,
    /// Soft (attenuated) beat.
    Weak,
    /// Neutral intermediate level.
    #[default]
    Normal,
    /// Strong (accented) beat.
    Strong,
}

/// Global velocity multipliers (in percent) of the four accent levels,
/// hand-editable in the config file. The accent multiplies a pixel's
/// saturation-derived velocity by the percentage of the level sitting on
/// its beat; the result is clamped to 1–127. 100 = neutral.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(default)]
pub struct AccentLevels {
    pub off: u8,
    pub weak: u8,
    pub normal: u8,
    pub strong: u8,
}

impl Default for AccentLevels {
    fn default() -> Self {
        Self {
            off: 100,
            weak: 45,
            normal: 75,
            strong: 120,
        }
    }
}

impl AccentLevels {
    /// Velocity multiplier (percent) of a level.
    pub fn percent(self, level: AccentLevel) -> u8 {
        match level {
            AccentLevel::Off => self.off,
            AccentLevel::Weak => self.weak,
            AccentLevel::Normal => self.normal,
            AccentLevel::Strong => self.strong,
        }
    }
}

/// Sound currently selected on a MIDI channel, as heard on the MIDI input
/// or sent by the app itself. Banks are optional: we only know them when
/// a Bank Select has actually been received (a device's power-on bank
/// can't be queried over MIDI).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub struct ProgramState {
    pub bank_msb: Option<u8>, // CC 0
    pub bank_lsb: Option<u8>, // CC 32
    pub program: Option<u8>,  // Program Change, 0–127
}

impl ProgramState {
    /// True once a Program Change has been learned or sent (banks alone
    /// don't identify a sound).
    pub fn is_known(&self) -> bool {
        self.program.is_some()
    }
}

/// State of an individual voice in polyphonic mode (one per R/G/B channel).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ChannelVoice {
    pub note: u8,
    pub note_is_on: bool,
}

impl ChannelVoice {
    pub fn new() -> Self {
        Self {
            note: 0,
            note_is_on: false,
        }
    }
}

impl Default for ChannelVoice {
    fn default() -> Self {
        Self::new()
    }
}

pub struct ImageState {
    pub original: Mutex<Option<DynamicImage>>,
    pub processed: Mutex<Option<DynamicImage>>,
    /// Bumped (under the `original` lock) every time the original image is
    /// replaced. The image commands run concurrently off the main thread:
    /// a grid render started on an older original must not install its
    /// result over the new one (see `apply_image_adjustments`).
    pub generation: AtomicU64,
}

impl Default for ImageState {
    fn default() -> Self {
        Self {
            original: Mutex::new(None),
            processed: Mutex::new(None),
            generation: AtomicU64::new(0),
        }
    }
}

impl ImageState {
    /// Replaces the original image and clears the processed grid (it no
    /// longer matches: the frontend re-renders it right after). Bumps the
    /// generation so an in-flight render of the previous original is
    /// discarded.
    pub fn replace_original(&self, img: DynamicImage) {
        {
            let mut original = self.original.lock_safe();
            *original = Some(img);
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        *self.processed.lock_safe() = None;
    }
}

/// Cached flat pixel sequence (absolute image indexes) built from a
/// synth's zones. Rebuilt lazily by the metronome thread only when the
/// grid dimensions no longer match, and explicitly invalidated whenever
/// the zones or the reading options change (see `Synth::invalidate_sequence`).
#[derive(Clone)]
pub struct CachedSequence {
    pub width: usize,
    pub height: usize,
    pub sequence: Vec<usize>,
}

/// Source of [`Synth::uid`]: process-wide, monotonic, never reused.
static NEXT_SYNTH_UID: AtomicU64 = AtomicU64::new(1);

/// State of an individual synthesizer. Internal state: the UI receives a
/// [`SynthView`] (configuration flattened) rather than this struct.
#[derive(Clone)]
pub struct Synth {
    pub id: u32,
    /// Internal identity, unique for the process lifetime and never
    /// renumbered (unlike `id`, which follows the display order). Deferred
    /// work captured against a synth — the pizzicato gates and the manual
    /// step cutoffs — targets this uid, so a reorder in the meantime can
    /// never redirect it to another synth.
    pub uid: u64,
    /// Number shown in the default title ("Synth #n"). Attributed once
    /// at creation from a dedicated counter, never changed nor reused:
    /// unlike the id (renumbered with the stack's display order), it is
    /// stable for the synth's whole lifetime, so the user never sees a
    /// synth's default name change under a reorder or a removal.
    pub display_number: u32,
    pub name: Option<String>, // custom display name; None = default "Synth #id"
    pub zones: Vec<Zone>,     // connected zones to play (empty = nothing selected)
    pub mute_zones: Vec<Zone>, // manually silenced pixels (rests): the playhead still
    // travels over them but no note is sounded (empty = none)
    /// Configuration, serialized with the session and the config file.
    pub config: SynthConfig,
    /// Volatile playback state: rebuilt while playing, never serialized.
    pub playback: Playback,
}

impl Synth {
    pub fn new(id: u32) -> Self {
        Self {
            id,
            uid: NEXT_SYNTH_UID.fetch_add(1, Ordering::Relaxed),
            // Fallback: callers that build a synth without an explicit
            // number (template, session restore) set it right after
            display_number: id,
            name: None,
            zones: Vec::new(),      // empty = nothing selected
            mute_zones: Vec::new(), // empty = no manually silenced pixel
            config: SynthConfig::default(),
            playback: Playback::default(),
        }
    }

    /// Drops the cached pixel sequence: the zones, the reading direction,
    /// the sorted reading or the grid must have changed. The metronome
    /// rebuilds it on the next tick.
    pub fn invalidate_sequence(&mut self) {
        self.playback.cached_sequence = None;
    }

    /// Turns off every sounding note of the synth (monophonic note and
    /// polyphonic voices) on its current port and channel, clears their
    /// flags, and bumps the note generation so any deferred Note Off
    /// (pizzicato gate, manual step cutoff) scheduled for them is
    /// cancelled. The single release path of the crate: every place that
    /// changes the routing, the mode, or drops a synth goes through it, so
    /// no note is ever left hanging.
    pub fn release_notes(&mut self, midi: &MidiState) {
        let (port, channel) = (self.config.midi_port, self.config.channel);
        self.release_notes_with(|note| midi.note_off(port, channel, note));
    }

    /// [`Synth::release_notes`], handing each Note Off to `emit_off` instead
    /// of sending it: lets the metronome tick queue the messages and send
    /// them once the synth lock is released (see `WakeOutput`).
    pub fn release_notes_with(&mut self, mut emit_off: impl FnMut(u8)) {
        if self.playback.note_is_on {
            emit_off(self.playback.note);
            self.playback.note_is_on = false;
        }
        for voice in self.playback.poly_voices.iter_mut() {
            if voice.note_is_on {
                emit_off(voice.note);
                voice.note_is_on = false;
            }
        }
        self.playback.note_generation = self.playback.note_generation.wrapping_add(1);
    }

    /// Stops the playback (playhead state reset) and releases its notes.
    /// Also cancels a pending launch: an armed synth never survives a stop
    /// (nor a panic).
    pub fn stop_playback(&mut self, midi: &MidiState) {
        self.playback.playing = false;
        self.playback.armed = false;
        self.playback.end_pending = false;
        self.playback.tempo_accumulator = 0.0;
        self.playback.start_pending = false;
        self.playback.stop_pending = false;
        self.playback.pattern_step = 0;
        self.playback.accent_slot = 0;
        self.release_notes(midi);
    }

    /// Playback state exposed to the UI (see [`SynthPlaybackState`]).
    pub fn playback_state(&self) -> SynthPlaybackState {
        if self.playback.playing {
            SynthPlaybackState::Playing
        } else if self.playback.armed {
            SynthPlaybackState::Armed
        } else {
            SynthPlaybackState::Stopped
        }
    }
}

/// Bounds of the per-synth tempo ratio offered by the UI (1/2 to 2 of the
/// global metronome tempo). Kept in sync with the `.synth-tempo` options.
pub const TEMPO_RATIO_MIN: f64 = 0.5;
pub const TEMPO_RATIO_MAX: f64 = 2.0;

/// The exact ratios offered by the `.synth-tempo` select, in display order.
/// Older sessions and config files stored 2/3 and 4/3 as the truncated
/// decimals 0.66 and 1.33, which put the synth slightly off the master grid
/// (a 0.66 synth needs 19 wakes per step instead of 18), and they could hold
/// 5/4 (1.25), which is no longer offered: every value is snapped to the
/// nearest entry by [`normalize_tempo_ratio`].
pub const TEMPO_RATIOS: [f64; 7] = [0.5, 2.0 / 3.0, 0.75, 1.0, 4.0 / 3.0, 1.5, 2.0];

/// Clamps a tempo ratio to the UI range and snaps it to the nearest exact
/// fraction offered by the select. A non-finite value (never sent through
/// JSON, defensive) falls back to 1.
pub fn normalize_tempo_ratio(ratio: f64) -> f64 {
    if !ratio.is_finite() {
        return 1.0;
    }
    let clamped = ratio.clamp(TEMPO_RATIO_MIN, TEMPO_RATIO_MAX);
    let mut best = 1.0;
    for &exact in &TEMPO_RATIOS {
        if (exact - clamped).abs() < (best - clamped).abs() {
            best = exact;
        }
    }
    best
}

/// Per-synth pattern deciding on which of its own steps the pixels are
/// played. The pattern is counted in the synth's steps (its tempo ratio),
/// never in raw metronome beats. Its length is `sections * N` (N being the
/// global time signature's numerator) and never exceeds 16; a step that is
/// not checked is a rest that leaves the pixel playhead on the same pixel.
///
/// The invariant "at least one checked step" must hold everywhere: in the
/// UI, in the commands that update it, and after a session load (see
/// [`PlayPattern::sanitized`], [`PlayPattern::normalized_for`] and the
/// defensive guard of [`PlayPattern::plays`]).
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct PlayPattern {
    /// Off by default: the historical behaviour plays every step.
    pub enabled: bool,
    /// One entry per step, `true` = play. Length ≤ `MAX_STEPS`.
    pub steps: Vec<bool>,
    /// Number of N-step sections; `steps.len() == sections * N` when N is
    /// known (the commands validate it, a session load normalizes it).
    pub sections: u8,
}

impl Default for PlayPattern {
    fn default() -> Self {
        Self {
            enabled: false,
            steps: vec![true],
            sections: 1,
        }
    }
}

impl PlayPattern {
    /// Hard cap of the pattern length, in steps.
    pub const MAX_STEPS: usize = 16;

    /// Number of steps actually read: the stored length capped to 16, at
    /// least one (a corrupted empty pattern still has a single step).
    pub fn step_count(&self) -> usize {
        self.steps.len().clamp(1, Self::MAX_STEPS)
    }

    /// Whether the step at `index` plays. Disabled = every step plays, so
    /// the historical behaviour is strictly unchanged. An invalid pattern
    /// (empty, or no checked step at all) is treated defensively as "first
    /// step checked": a corrupted value can never freeze a synth forever.
    pub fn plays(&self, index: usize) -> bool {
        if !self.enabled {
            return true;
        }
        let count = self.step_count();
        if self.steps.is_empty() || !self.steps.iter().take(count).any(|&step| step) {
            return index.is_multiple_of(count);
        }
        self.steps[index % count]
    }

    /// A copy with the N-independent invariant restored: at most 16 steps,
    /// nothing empty, at least one checked step, at least one section.
    pub fn sanitized(&self) -> Self {
        let mut steps: Vec<bool> = self.steps.iter().copied().take(Self::MAX_STEPS).collect();
        if steps.is_empty() {
            steps.push(true);
        } else if !steps.iter().any(|&step| step) {
            steps[0] = true;
        }
        Self {
            enabled: self.enabled,
            steps,
            sections: self.sections.clamp(1, Self::MAX_STEPS as u8),
        }
    }

    /// A copy normalized against the current time signature numerator:
    /// truncates to the largest whole number of N-step sections that fits
    /// in 16 (an empty/odd pattern falls back to one section), derives the
    /// section count from the actual length, and checks the first step when
    /// no step is left checked. Used on session load and on synth creation,
    /// where the pattern may predate a numerator change.
    pub fn normalized_for(&self, numerator: usize) -> Self {
        let n = numerator.clamp(1, Self::MAX_STEPS);
        let mut steps: Vec<bool> = self.steps.iter().copied().take(Self::MAX_STEPS).collect();
        let usable = (steps.len() / n) * n;
        if usable == 0 {
            steps = vec![false; n];
        } else {
            steps.truncate(usable);
        }
        if !steps.iter().any(|&step| step) {
            steps[0] = true;
        }
        let sections = (steps.len() / n).max(1) as u8;
        Self {
            enabled: self.enabled,
            steps,
            sections,
        }
    }

    /// Appends a copy of the last section, unless the total length would
    /// exceed 16 steps. Returns `None` when the limit is reached.
    pub fn with_added_section(&self, numerator: usize) -> Option<Self> {
        let n = numerator.clamp(1, Self::MAX_STEPS);
        let base = self.normalized_for(n);
        if base.steps.len() + n > Self::MAX_STEPS {
            return None;
        }
        let last = base.steps[base.steps.len() - n..].to_vec();
        let mut steps = base.steps;
        steps.extend(last);
        Some(Self {
            enabled: base.enabled,
            sections: (steps.len() / n) as u8,
            steps,
        })
    }

    /// Removes the last section, whether it holds checked steps or not,
    /// unless it is the only one. The removal is always allowed by the
    /// "at least one checked step" invariant: when the remaining steps are
    /// all unchecked (the checked ones lived in the removed section), the
    /// first step is checked.
    pub fn with_removed_section(&self, numerator: usize) -> Option<Self> {
        let n = numerator.clamp(1, Self::MAX_STEPS);
        let base = self.normalized_for(n);
        let len = base.steps.len();
        if len <= n {
            return None;
        }
        let mut steps = base.steps[..len - n].to_vec();
        if !steps.iter().any(|&step| step) {
            steps[0] = true;
        }
        Some(Self {
            enabled: base.enabled,
            sections: (steps.len() / n) as u8,
            steps,
        })
    }

    /// Section-by-section remap of the pattern when the time signature's
    /// numerator changes. Grown sections get empty steps appended; shrunk
    /// ones lose their last steps. If the total length then exceeds 16,
    /// whole sections are dropped from the end (the first one is always
    /// kept, N ≤ 16). An all-unchecked result checks its first step.
    pub fn remapped(&self, old_numerator: usize, new_numerator: usize) -> Self {
        let old_n = old_numerator.clamp(1, Self::MAX_STEPS);
        let new_n = new_numerator.clamp(1, Self::MAX_STEPS);
        let base = self.normalized_for(old_n);
        let mut steps = Vec::with_capacity(base.steps.len().max(new_n));
        for section in base.steps.chunks(old_n) {
            if new_n > old_n {
                steps.extend_from_slice(section);
                let grown = steps.len() + (new_n - old_n);
                steps.resize(grown, false);
            } else {
                steps.extend_from_slice(&section[..new_n.min(section.len())]);
            }
        }
        while steps.len() > Self::MAX_STEPS {
            let kept = steps.len() - new_n;
            steps.truncate(kept);
        }
        if steps.is_empty() {
            steps.push(true);
        } else if !steps.iter().any(|&step| step) {
            steps[0] = true;
        }
        Self {
            enabled: self.enabled,
            sections: (steps.len() / new_n).max(1) as u8,
            steps,
        }
    }
}

/// Per-synth configuration: every field saved in a session's synth entry
/// and offered as the config file's default synth template. Serializable,
/// and sanitized when applied (see [`SynthConfig::to_synth`]).
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct SynthConfig {
    pub tempo_ratio: f64, // playback speed relative to the metronome (1.0 = metronome tempo)
    /// Fixed positive delay applied to the notes of each step, in percent of
    /// the synth's own step (one beat divided by `tempo_ratio`), 0–50.
    /// 0 = the historical behavior, no delay.
    #[serde(default)]
    pub note_offset: u8,
    pub channel: u8,                         // MIDI channel 0-15
    pub midi_port: usize,                    // MIDI output port index (see list_midi_ports)
    pub mode: SynthMode,                     // pixel-to-note translation mode
    pub loop_enabled: bool,                  // loop playback or stop at end of range
    pub back_and_forth: bool, // bounce back and forth (mutually exclusive with the loop)
    pub reading_direction: ReadingDirection, // order in which the sequence is built
    pub sorted_reading: bool, // read the pixels by absolute position, not zone by zone
    pub velocity_min: u8,     // floor of the velocity range (0-126)
    pub velocity_max: u8,     // ceiling of the velocity range (1-127)
    pub velocity_relative: bool, // true: saturation rescaled onto [min, max]
    pub volume: u8,           // channel volume as a raw MIDI value, sent as CC 7
    pub hue_shift: u16,       // hue shift in degrees (0-360), monophonic mode
    pub note_mapping: NoteMapping, // hue -> note mapping, monophonic mode
    pub channel_enabled: [bool; 3], // R, G, B enabled/disabled, polyphonic mode
    pub note_lengths: Vec<NoteLength>, // enabled lengths; empty = all quarter notes
    pub note_length_reversed: bool, // flip the brightness->length mapping direction
    pub note_length_ternary: bool, // true: lengths are triplets (3 in the time of 2)
    pub note_sustain: bool,   // true: notes hold their full length; false: pizzicato
    pub note_legato: bool,    // true: tie identical consecutive notes (no re-attack)
    pub mono_note_range: [bool; 3], // bass/medium/treble for the monophonic note
    pub voice_note_ranges: [[bool; 3]; 3], // same, per R/G/B voice, polyphonic mode
    pub scale: Scale,         // scale the derived notes are snapped to (12 semitones = none)
    pub scale_root: u8,       // scale tonic as a pitch class 0-11 (0 = C)
    pub quantize: bool,       // snap the step rate so a whole number of steps fills the bar
    /// Chance: each step has `chance_probability` % of being played and is
    /// otherwise silenced (a rest, rhythm unchanged). Re-rolled on every
    /// step, so a looping sequence differs from one pass to the next.
    pub chance: bool,
    /// Chance of a step being played while `chance` is on, in percent (1-100;
    /// 100 = every step is played).
    pub chance_probability: u8,
    /// Accent the played pixels by their position in the measure: when on,
    /// the velocity of each pixel is scaled by the accent level of the beat
    /// it starts on (see `accent_pattern` and the global `accent_levels`).
    pub accent_enabled: bool,
    /// One accent level per beat unit of the bar, read in the global time
    /// signature's order (slot 0 = downbeat). Padded to 16; the entries past
    /// the signature's numerator are unused. Defaults to the 4/4 hierarchy.
    #[serde(default = "default_accent_pattern")]
    pub accent_pattern: [AccentLevel; 16],
    /// Play pattern: the steps of this synth's own tempo on which a pixel is
    /// actually played. Disabled by default (every step plays, the
    /// historical behaviour); its length is a whole number of sections of N
    /// steps (N = global numerator) and never exceeds 16.
    pub play_pattern: PlayPattern,
    /// Play pattern: the duration of every step — rests included — while the
    /// pattern drives the reading, kept independently of `note_lengths`.
    /// `None` = never picked: the shortest enabled length is used and the
    /// first activation pins it (see `pattern_length_or_shortest`). Leaving
    /// the pattern restores `note_lengths` exactly, so the two selections
    /// never overwrite each other.
    #[serde(default)]
    pub pattern_length: Option<NoteLength>,
}

/// Default accent pattern (the 4/4 hierarchy): used when a config file or a
/// session predates the accent fields.
fn default_accent_pattern() -> [AccentLevel; 16] {
    TimeSignature::FourFour.default_accent_pattern()
}

impl Default for SynthConfig {
    fn default() -> Self {
        Self {
            tempo_ratio: 1.0,
            note_offset: 0,
            channel: 0,
            midi_port: 0,
            mode: SynthMode::Monophonic,
            loop_enabled: true,
            back_and_forth: false,
            reading_direction: ReadingDirection::LeftToRight,
            sorted_reading: false,
            velocity_min: 0,
            velocity_max: 127,
            velocity_relative: true,
            volume: 127,
            hue_shift: 0,
            note_mapping: NoteMapping::Linear,
            channel_enabled: [true, true, true],
            note_lengths: vec![NoteLength::Quarter],
            pattern_length: None,
            note_length_reversed: false,
            note_length_ternary: false,
            note_sustain: false,
            note_legato: false,
            mono_note_range: [false, false, false],
            voice_note_ranges: [[false, false, false]; 3],
            scale: Scale::default(),
            scale_root: 0,
            quantize: false,
            chance: false,
            chance_probability: 100,
            accent_enabled: false,
            accent_pattern: TimeSignature::FourFour.default_accent_pattern(),
            play_pattern: PlayPattern::default(),
        }
    }
}

impl SynthConfig {
    /// Builds a synth with this configuration applied, sanitizing the
    /// hand-editable values (config file / session) as the old template did.
    pub fn to_synth(&self, id: u32) -> Synth {
        let mut synth = Synth::new(id);
        synth.config = self.sanitized();
        synth
    }

    /// A copy with every hand-editable value (config file / session)
    /// brought into the range the commands themselves enforce, so a synth
    /// restored from a file never holds a value the UI could not set.
    pub fn sanitized(&self) -> Self {
        let mut config = self.clone();
        config.loop_enabled = self.loop_enabled && !self.back_and_forth;
        config.tempo_ratio = normalize_tempo_ratio(self.tempo_ratio);
        config.note_offset = self.note_offset.min(50);
        config.channel = self.channel.min(15);
        config.volume = self.volume.min(127);
        config.velocity_min = self.velocity_min.min(126);
        config.velocity_max = self.velocity_max.clamp(config.velocity_min, 127);
        config.hue_shift = self.hue_shift.min(360);
        config.note_lengths = normalize_note_lengths(&self.note_lengths);
        config.scale = self.scale.sanitized();
        config.scale_root = self.scale_root.min(11);
        config.chance_probability = self.chance_probability.clamp(1, 100);
        config.play_pattern = self.play_pattern.sanitized();
        config
    }

    /// The configuration of an existing synth.
    pub fn from_synth(synth: &Synth) -> Self {
        synth.config.clone()
    }

    /// Duration of every step of the play pattern: the length picked for the
    /// pattern, or — until one has ever been picked (a session or config saved
    /// before the field existed) — the shortest enabled length. The first
    /// activation stores it (see `store_play_pattern`), so later activations
    /// keep it.
    pub fn pattern_length_or_shortest(&self) -> NoteLength {
        self.pattern_length
            .unwrap_or_else(|| shortest_note_length(&self.note_lengths))
    }
}

/// Deduplicates the enabled note lengths (keeping their first
/// occurrence), and replaces an empty list by a single quarter note: the
/// UI always keeps at least one length enabled, and an empty list must
/// mean the same thing live and after a save/reload.
pub fn normalize_note_lengths(lengths: &[NoteLength]) -> Vec<NoteLength> {
    let mut out: Vec<NoteLength> = Vec::with_capacity(lengths.len());
    for &length in lengths {
        if !out.contains(&length) {
            out.push(length);
        }
    }
    if out.is_empty() {
        out.push(NoteLength::Quarter);
    }
    out
}

/// The shortest of the given lengths: the play pattern's default step length.
/// An empty list falls back to a quarter note, exactly like
/// [`normalize_note_lengths`] (a sanitized list is never empty).
pub fn shortest_note_length(lengths: &[NoteLength]) -> NoteLength {
    lengths
        .iter()
        .copied()
        .min_by_key(|length| length.rank())
        .unwrap_or(NoteLength::Quarter)
}

/// Volatile playback state of a synth: rebuilt while playing, derived from
/// the configuration and the image, and never serialized.
#[derive(Clone)]
pub struct Playback {
    pub playing: bool,                           // currently playing
    pub armed: bool,        // waiting for its launch boundary (play button blinks)
    pub cursor: usize,      // index into the zone pixel sequence
    pub note: u8,           // current fixed MIDI note (monophonic)
    pub play_forward: bool, // travel direction (flipped by back-and-forth)
    pub end_pending: bool,  // end of a non-looping sequence reached
    pub tempo_accumulator: f64, // beats accumulated toward the next step
    pub active_note: bool,  // false if the current pixel is out of range (muted)
    pub note_is_on: bool,   // true if a MIDI note is currently sounding
    pub velocity: u8,       // current MIDI velocity (1-127)
    pub poly_voices: [ChannelVoice; 3], // independent MIDI state per R/G/B channel
    pub note_generation: u32, // bumped on each articulation (stale Note Off guard)
    pub cached_sequence: Option<CachedSequence>, // derived pixel sequence cache
    pub start_pending: bool, // first step not played yet (launch pending; see `should_launch`)
    pub stop_pending: bool, // leaving a scene: stop at the next launch boundary
    pub upcoming_seq: u64,  // monotonic counter of the `synth-pixel-upcoming` announcements
    /// Index of the play pattern's next step (volatile, never serialized).
    /// Independent of the pixel cursor: reset at play / rewind / stop.
    pub pattern_step: usize,
    /// Accent slot of the next played step (volatile, never serialized): the
    /// number of steps played since the last reset, reduced modulo the time
    /// signature's numerator. It is the synth's own accent cycle: it advances
    /// with the pixel cursor (a played step), ignores the sequence loop, the
    /// rests and the master clock alike, so two consecutive steps never read
    /// the same slot. Reset at play / rewind / stop, like the other read
    /// counters.
    pub accent_slot: usize,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            playing: false,
            armed: false,
            cursor: 0,
            note: 69, // A4
            play_forward: true,
            end_pending: false,
            tempo_accumulator: 0.0,
            active_note: true,
            note_is_on: false,
            velocity: 100,
            poly_voices: [
                ChannelVoice::new(),
                ChannelVoice::new(),
                ChannelVoice::new(),
            ],
            note_generation: 0,
            cached_sequence: None,
            start_pending: false,
            stop_pending: false,
            upcoming_seq: 0,
            pattern_step: 0,
            accent_slot: 0,
        }
    }
}

/// Playback flags produced by one articulation (a step, or the same step
/// deferred by the note offset). Applying it only when the MIDI messages are
/// actually sent keeps the state coherent: an articulation delayed by the
/// offset never marks its notes as sounding before they are, so a stop in
/// between releases the notes that were really on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArticulationState {
    Mono {
        note: u8,
        note_is_on: bool,
        active_note: bool,
    },
    Poly {
        notes: [u8; 3],
        sounding: [bool; 3],
        active_note: bool,
    },
}

impl ArticulationState {
    /// Applies the flags to the synth's volatile playback state.
    pub fn apply(&self, playback: &mut Playback) {
        match self {
            Self::Mono {
                note,
                note_is_on,
                active_note,
            } => {
                playback.note = *note;
                playback.note_is_on = *note_is_on;
                playback.active_note = *active_note;
            }
            Self::Poly {
                notes,
                sounding,
                active_note,
            } => {
                for (i, voice) in playback.poly_voices.iter_mut().enumerate() {
                    voice.note = notes[i];
                    voice.note_is_on = sounding[i];
                }
                playback.active_note = *active_note;
            }
        }
    }

    /// Notes still sounding once this articulation is applied, split the way
    /// the deferred Note Off scheduler expects them.
    pub fn gate_notes(&self) -> (Option<u8>, Vec<u8>) {
        match self {
            Self::Mono {
                note, note_is_on, ..
            } => (note_is_on.then_some(*note), Vec::new()),
            Self::Poly {
                notes, sounding, ..
            } => (
                None,
                (0..3).filter(|&i| sounding[i]).map(|i| notes[i]).collect(),
            ),
        }
    }

    /// Clears the sounding flags: used when a pizzicato articulation is
    /// released in the same deferred batch as its Note On.
    pub fn release(&mut self) {
        match self {
            Self::Mono { note_is_on, .. } => *note_is_on = false,
            Self::Poly { sounding, .. } => *sounding = [false; 3],
        }
    }
}

/// Serializable view of a synth for the UI: identity, selection and the
/// configuration flattened — the same shape as a session's synth entry.
/// `Synth` itself is internal state and is never sent as-is.
#[derive(Serialize)]
pub struct SynthView {
    pub id: u32,
    pub display_number: u32,
    pub name: Option<String>,
    pub zones: Vec<Zone>,
    pub mute_zones: Vec<Zone>,
    #[serde(flatten)]
    pub config: SynthConfig,
}

impl From<&Synth> for SynthView {
    fn from(synth: &Synth) -> Self {
        Self {
            id: synth.id,
            display_number: synth.display_number,
            name: synth.name.clone(),
            zones: synth.zones.clone(),
            mute_zones: synth.mute_zones.clone(),
            config: synth.config.clone(),
        }
    }
}

/// Registry of all synthesizers created by the user.
pub struct SynthState {
    pub synths: Mutex<HashMap<u32, Synth>>,
    pub next_id: Mutex<u32>,
    /// Source of the display numbers (see `Synth::display_number`):
    /// monotonic, never decremented — a removed synth's number is
    /// permanently retired, so names never shift or get reused.
    pub next_display_number: Mutex<u32>,
}

impl Default for SynthState {
    fn default() -> Self {
        Self {
            synths: Mutex::new(HashMap::new()),
            next_id: Mutex::new(1),
            next_display_number: Mutex::new(1),
        }
    }
}

/// One outgoing MIDI note message, captured by the test seam of
/// [`MidiState`] instead of being sent to a device.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordedNote {
    On {
        port: usize,
        channel: u8,
        note: u8,
        velocity: u8,
    },
    Off {
        port: usize,
        channel: u8,
        note: u8,
    },
}

/// Open MIDI output connections, one per output port index. The first
/// available port is opened automatically at startup; the other ports are
/// opened lazily, on first use by a synthesizer.
pub struct MidiState {
    pub connections: Mutex<HashMap<usize, crate::midi::OutputConnection>>,
    /// Instant of the last failed open per port index, with its backoff: the
    /// port is not retried on every note while it is missing (see
    /// `midi::with_connection`).
    pub failed_opens: Mutex<HashMap<usize, crate::midi::FailedOpen>>,
    /// Last known program per (output port, channel), learned from the
    /// MIDI input or set by the app itself. Survives synth removal: it is
    /// channel state, not synth state.
    pub known_programs: Mutex<HashMap<(usize, u8), ProgramState>>,
    /// Open MIDI input connections (one per input port), kept alive for
    /// the app's lifetime so Program Change / Bank Select messages sent
    /// by the instruments keep being tracked.
    /// Each with the stable OS id of its port ("" for the app's virtual
    /// input), so the hot-plug watcher only opens the new ports.
    pub input_connections: Mutex<Vec<(String, midir::MidiInputConnection<()>)>>,
    /// Cache of the output-port indices used by the master clock
    /// broadcast, with the instant it was built: refreshed at most once
    /// per second (see `midi::broadcast_realtime`).
    pub broadcast_ports: Mutex<Option<(std::time::Instant, Vec<usize>)>>,
    /// Test seam: every Note On / Note Off the engine sends, in order, so a
    /// test can check the pairing without a MIDI device (see
    /// `MidiState::note_on`). Test builds only: the production layout and
    /// cost are unchanged.
    #[cfg(test)]
    pub recorded_notes: Mutex<Vec<RecordedNote>>,
}

impl Default for MidiState {
    fn default() -> Self {
        Self {
            connections: Mutex::new(HashMap::new()),
            failed_opens: Mutex::new(HashMap::new()),
            known_programs: Mutex::new(HashMap::new()),
            input_connections: Mutex::new(Vec::new()),
            broadcast_ports: Mutex::new(None),
            #[cfg(test)]
            recorded_notes: Mutex::new(Vec::new()),
        }
    }
}

// Zone-geometry tests live in the `zone` module; the renumber tests
// live in `synth.rs` next to `renumber_synths`.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_scales_are_valid_definitions() {
        let scales = builtin_scales();
        assert_eq!(scales.len(), 14);
        for (id, scale) in scales {
            assert!(!id.is_empty());
            assert!(!scale.name.is_empty());
            assert!(!scale.notes.is_empty());
            assert!(scale.notes.iter().all(|note| *note < 12));
            assert_eq!(
                scale.notes,
                scale.sanitized().notes,
                "{id} notes are normalized"
            );
        }
        assert_eq!(
            builtin_scale("major").unwrap().notes,
            vec![0, 2, 4, 5, 7, 9, 11]
        );
        assert!(builtin_scale("unknown").is_none());
    }

    #[test]
    fn synth_config_defaults_missing_note_mapping_to_linear() {
        // Sessions and config files written before the sector mapping existed
        // have no `note_mapping` key: serde's struct-level default keeps the
        // historical linear mapping.
        let config: SynthConfig = serde_json::from_str(r#"{"hue_shift": 45}"#).unwrap();
        assert_eq!(config.note_mapping, NoteMapping::Linear);
        assert_eq!(config.hue_shift, 45);
    }

    #[test]
    fn the_pattern_length_is_optional_and_falls_back_on_the_shortest_length() {
        // Sessions and config files written before the play pattern's own
        // length existed carry no `pattern_length`: the shortest enabled length
        // is used until the first activation pins it.
        let legacy: SynthConfig =
            serde_json::from_str(r#"{"note_lengths": ["whole", "eighth"]}"#).unwrap();
        assert_eq!(legacy.pattern_length, None);
        assert_eq!(legacy.pattern_length_or_shortest(), NoteLength::Eighth);

        // Once picked it is kept, whatever the enabled lengths are.
        let picked = SynthConfig {
            note_lengths: vec![NoteLength::Whole, NoteLength::Eighth],
            pattern_length: Some(NoteLength::Half),
            play_pattern: PlayPattern {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(picked.pattern_length_or_shortest(), NoteLength::Half);

        // The shortest ranking is the binary scale, not the enum order.
        assert_eq!(
            shortest_note_length(&[NoteLength::Whole, NoteLength::Sixteenth]),
            NoteLength::Sixteenth
        );
        assert_eq!(shortest_note_length(&[]), NoteLength::Quarter);

        // The sanitizer never moves one selection onto the other.
        let sanitized = picked.sanitized();
        assert_eq!(
            sanitized.note_lengths,
            vec![NoteLength::Whole, NoteLength::Eighth]
        );
        assert_eq!(sanitized.pattern_length, Some(NoteLength::Half));
    }

    #[test]
    fn synth_view_flattens_config_and_omits_playback() {
        // The UI payload (SynthView) must keep the historical flat shape:
        // config fields at the top level, no playback/derived state.
        let mut synth = Synth::new(1);
        synth.playback.cached_sequence = Some(CachedSequence {
            width: 2,
            height: 1,
            sequence: vec![0, 1],
        });
        let json = serde_json::to_value(SynthView::from(&synth)).unwrap();
        assert!(json.get("config").is_none()); // flattened, not nested
        assert!(json.get("tempo_ratio").is_some());
        assert!(json.get("playback").is_none());
        assert!(json.get("cached_sequence").is_none());
        assert!(json.get("zones").is_some());
    }

    #[test]
    fn invalidate_sequence_clears_the_cache() {
        let mut synth = Synth::new(1);
        synth.playback.cached_sequence = Some(CachedSequence {
            width: 2,
            height: 1,
            sequence: vec![],
        });
        synth.invalidate_sequence();
        assert!(synth.playback.cached_sequence.is_none());
    }

    #[test]
    fn to_synth_clamps_tempo_ratio_to_the_ui_range() {
        // Hand-edited sessions/config files may hold a stale ratio; it is
        // clamped to the values the `.synth-tempo` select offers.
        let low = SynthConfig {
            tempo_ratio: 0.05,
            ..Default::default()
        };
        assert_eq!(low.to_synth(1).config.tempo_ratio, TEMPO_RATIO_MIN);
        let high = SynthConfig {
            tempo_ratio: 4.0,
            ..Default::default()
        };
        assert_eq!(high.to_synth(1).config.tempo_ratio, TEMPO_RATIO_MAX);
        let in_range = SynthConfig {
            tempo_ratio: 0.75,
            ..Default::default()
        };
        assert_eq!(in_range.to_synth(1).config.tempo_ratio, 0.75);
    }

    #[test]
    fn to_synth_clamps_the_note_offset() {
        let high = SynthConfig {
            note_offset: 250,
            ..Default::default()
        };
        assert_eq!(high.to_synth(1).config.note_offset, 50);

        let in_range = SynthConfig {
            note_offset: 25,
            ..Default::default()
        };
        assert_eq!(in_range.to_synth(1).config.note_offset, 25);
        assert_eq!(SynthConfig::default().note_offset, 0);

        // A session/config entry written before the field existed reads as 0
        let legacy: SynthConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.note_offset, 0);
    }

    #[test]
    fn stop_playback_cancels_a_deferred_scene_stop() {
        let mut synth = Synth::new(1);
        synth.playback.playing = true;
        synth.playback.start_pending = true;
        synth.playback.stop_pending = true;
        synth.playback.accent_slot = 2;
        synth.stop_playback(&MidiState::default());
        assert!(!synth.playback.playing);
        assert!(!synth.playback.start_pending);
        assert!(!synth.playback.stop_pending);
        // The accent measure restarts with the transport
        assert_eq!(synth.playback.accent_slot, 0);
    }

    #[test]
    fn default_accent_pattern_marks_the_downbeat_strong() {
        let p = TimeSignature::FourFour.default_accent_pattern();
        assert_eq!(p[0], AccentLevel::Strong);
        assert_eq!(p[1], AccentLevel::Weak);
        assert_eq!(p[2], AccentLevel::Normal);
        assert_eq!(p[3], AccentLevel::Weak);
        // Slots past the numerator stay off
        assert_eq!(p[4], AccentLevel::Off);
        // A compound meter groups by three
        let s = TimeSignature::SixEight.default_accent_pattern();
        assert_eq!(s[0], AccentLevel::Strong);
        assert_eq!(s[3], AccentLevel::Normal);
        assert_eq!(s[6], AccentLevel::Off);
    }

    #[test]
    fn accent_levels_map_each_level_to_its_percentage() {
        let levels = AccentLevels {
            off: 100,
            weak: 60,
            normal: 80,
            strong: 120,
        };
        assert_eq!(levels.percent(AccentLevel::Off), 100);
        assert_eq!(levels.percent(AccentLevel::Weak), 60);
        assert_eq!(levels.percent(AccentLevel::Normal), 80);
        assert_eq!(levels.percent(AccentLevel::Strong), 120);
    }

    #[test]
    fn missing_accent_fields_default_to_the_four_four_hierarchy() {
        // A session / config written before the accent fields existed
        let config: SynthConfig = serde_json::from_str("{}").unwrap();
        assert!(!config.accent_enabled);
        assert_eq!(
            config.accent_pattern,
            TimeSignature::FourFour.default_accent_pattern()
        );
    }

    #[test]
    fn time_signature_from_parts_clamps_and_maps_to_presets() {
        // A named meter maps back to its variant (equality with the presets)
        assert_eq!(TimeSignature::from_parts(6, 8), TimeSignature::SixEight);
        assert_eq!(TimeSignature::from_parts(2, 2), TimeSignature::TwoTwo);
        // Numerator clamped to 1–16
        assert_eq!(TimeSignature::from_parts(17, 4).numerator(), 16);
        assert_eq!(TimeSignature::from_parts(0, 4).numerator(), 1);
        // Denominator snapped to the nearest power of two (ties to the lower)
        assert_eq!(TimeSignature::from_parts(3, 32).denominator(), 16);
        assert_eq!(TimeSignature::from_parts(3, 3).denominator(), 2);
        // An unmapped combination stays custom
        assert_eq!(
            TimeSignature::from_parts(13, 16),
            TimeSignature::Custom {
                numerator: 13,
                denominator: 16
            }
        );
    }

    #[test]
    fn time_signature_round_trips_as_a_fraction() {
        assert_eq!(
            serde_json::to_value(TimeSignature::SevenEight).unwrap(),
            serde_json::json!("7/8")
        );
        assert_eq!(
            serde_json::to_value(TimeSignature::Custom {
                numerator: 13,
                denominator: 16
            })
            .unwrap(),
            serde_json::json!("13/16")
        );
        let parsed: TimeSignature = serde_json::from_value(serde_json::json!("6/8")).unwrap();
        assert_eq!(parsed, TimeSignature::SixEight);
        // A hand-edited out-of-range value is sanitized on read
        let parsed: TimeSignature = serde_json::from_value(serde_json::json!("20/32")).unwrap();
        assert_eq!(parsed.numerator(), 16);
        assert_eq!(parsed.denominator(), 16);
        // Malformed input is rejected
        assert!(serde_json::from_value::<TimeSignature>(serde_json::json!("nope")).is_err());
    }

    fn steps(len: usize, checked: &[usize]) -> Vec<bool> {
        let mut steps = vec![false; len];
        for &i in checked {
            steps[i] = true;
        }
        steps
    }

    #[test]
    fn play_pattern_disabled_plays_every_step() {
        let pattern = PlayPattern {
            enabled: false,
            steps: steps(4, &[]),
            sections: 1,
        };
        for index in 0..32 {
            assert!(pattern.plays(index), "index {index}");
        }
    }

    #[test]
    fn play_pattern_resolves_each_section_and_loops() {
        // N = 4, four sections (16 steps): only steps 0, 5, 9 and 15 play
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(16, &[0, 5, 9, 15]),
            sections: 4,
        };
        for (index, plays) in [
            (0, true),
            (1, false),
            (4, false),
            (5, true),
            (9, true),
            (14, false),
            (15, true),
        ] {
            assert_eq!(pattern.plays(index), plays, "index {index}");
        }
        // The pattern loops on its own length, independently of the image
        for index in 0..16 {
            assert_eq!(pattern.plays(index), pattern.plays(index + 16));
        }
    }

    #[test]
    fn play_pattern_handles_one_and_sixteen_step_lengths() {
        // N = 1: a single checked step loops on itself
        let one = PlayPattern {
            enabled: true,
            steps: vec![true],
            sections: 1,
        };
        assert!(one.plays(1));
        assert!(one.plays(2));

        // N = 1 with a rest: the second step does not play
        let one_with_rest = PlayPattern {
            enabled: true,
            steps: vec![true, false],
            sections: 2,
        };
        assert!(!one_with_rest.plays(1));
        assert!(one_with_rest.plays(2));

        // N = 16: no section can be added, but the first step plays
        let sixteen = PlayPattern {
            enabled: true,
            steps: steps(16, &[0]),
            sections: 1,
        };
        assert!(sixteen.plays(0));
        assert!(!sixteen.plays(1));
    }

    #[test]
    fn play_pattern_sanitizes_the_invariant() {
        // Empty -> one checked step
        let empty = PlayPattern {
            enabled: true,
            steps: vec![],
            sections: 0,
        }
        .sanitized();
        assert_eq!(empty.steps, vec![true]);
        assert_eq!(empty.sections, 1);

        // All unchecked -> first step checked, length capped to 16
        let all_false = PlayPattern {
            enabled: true,
            steps: vec![false; 20],
            sections: 9,
        }
        .sanitized();
        assert_eq!(all_false.steps.len(), 16);
        assert!(all_false.steps[0]);
        assert!(all_false.steps[1..].iter().all(|step| !step));
    }

    #[test]
    fn play_pattern_defensive_guard_treats_an_invalid_pattern_as_first_step_checked() {
        // A corrupted in-memory pattern (no checked step) still plays on
        // the first step of its length, so a synth can never freeze.
        let invalid = PlayPattern {
            enabled: true,
            steps: vec![false; 4],
            sections: 1,
        };
        assert!(invalid.plays(0));
        assert!(!invalid.plays(1));
        assert!(invalid.plays(4));

        // An empty pattern behaves like a single checked step.
        let empty = PlayPattern {
            enabled: true,
            steps: vec![],
            sections: 0,
        };
        assert!(empty.plays(0));
        assert!(empty.plays(1));
    }

    #[test]
    fn missing_play_pattern_defaults_to_disabled() {
        let config: SynthConfig = serde_json::from_str("{}").unwrap();
        assert!(!config.play_pattern.enabled);
        assert_eq!(config.play_pattern.steps, vec![true]);
    }

    #[test]
    fn play_pattern_serializes_enabled_steps_and_sections() {
        let pattern = PlayPattern {
            enabled: true,
            steps: vec![true, false, false, false],
            sections: 1,
        };
        let value = serde_json::to_value(&pattern).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "enabled": true,
                "steps": [true, false, false, false],
                "sections": 1,
            })
        );
        let restored: PlayPattern = serde_json::from_value(value).unwrap();
        assert_eq!(restored, pattern);
    }

    #[test]
    fn play_pattern_normalized_for_truncates_and_repairs() {
        // A session saved under another numerator: 6 steps with N = 4 is
        // truncated to one whole section, first step checked
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(6, &[]),
            sections: 0,
        }
        .normalized_for(4);
        assert_eq!(pattern.steps, vec![true, false, false, false]);
        assert_eq!(pattern.sections, 1);
        assert!(pattern.plays(0));
        assert!(!pattern.plays(1));

        // Longer than 16: the largest whole number of sections is kept
        let long = PlayPattern {
            enabled: true,
            steps: steps(20, &[0]),
            sections: 5,
        }
        .normalized_for(4);
        assert_eq!(long.steps.len(), 16);
        assert_eq!(long.sections, 4);
    }

    #[test]
    fn play_pattern_adds_a_copy_of_the_last_section() {
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(4, &[0]),
            sections: 1,
        };
        let added = pattern.with_added_section(4).unwrap();
        assert_eq!(added.steps, steps(8, &[0, 4]));
        assert_eq!(added.sections, 2);

        // Up to four sections at N = 4, never more
        let full = PlayPattern {
            enabled: true,
            steps: steps(16, &[0]),
            sections: 4,
        };
        assert!(full.with_added_section(4).is_none());
        assert!(full.with_added_section(5).is_none()); // 16 + 5 > 16
    }

    #[test]
    fn play_pattern_removes_only_the_last_section() {
        // Filled last section: its steps disappear
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(8, &[0, 5]),
            sections: 2,
        };
        let removed = pattern.with_removed_section(4).unwrap();
        assert_eq!(removed.steps, steps(4, &[0]));
        assert_eq!(removed.sections, 1);

        // Empty last section: still removable
        let empty_last = PlayPattern {
            enabled: true,
            steps: steps(8, &[0]),
            sections: 2,
        };
        let removed = empty_last.with_removed_section(4).unwrap();
        assert_eq!(removed.steps, steps(4, &[0]));

        // The first section is never removed
        assert!(removed.with_removed_section(4).is_none());
    }

    #[test]
    fn play_pattern_removing_the_only_checked_section_checks_the_first_step() {
        // All checked steps live in the last section: after its removal the
        // remaining section would be empty, so its first step is checked
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(8, &[5]),
            sections: 2,
        };
        let removed = pattern.with_removed_section(4).unwrap();
        assert_eq!(removed.steps, steps(4, &[0]));
        assert!(removed.plays(0));
    }

    #[test]
    fn play_pattern_remap_grows_each_section_with_empty_steps() {
        // N = 4 -> 5: one empty step appended to each section
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(8, &[0, 5]),
            sections: 2,
        };
        let remapped = pattern.remapped(4, 5);
        assert_eq!(remapped.steps, steps(10, &[0, 6]));
        assert_eq!(remapped.sections, 2);

        // N = 4 -> 6: two sections still fit (12 steps)
        let remapped = pattern.remapped(4, 6);
        assert_eq!(remapped.steps.len(), 12);
        assert!(remapped.steps[7]); // step 5 of the second section
    }

    #[test]
    fn play_pattern_remap_drops_whole_sections_from_the_end() {
        // Four 4-step sections -> N = 5 would need 20 steps: only the first
        // three sections fit in 16, the last one is dropped
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(16, &[0, 15]),
            sections: 4,
        };
        let remapped = pattern.remapped(4, 5);
        assert_eq!(remapped.steps.len(), 15);
        assert_eq!(remapped.sections, 3);
        // The checked step of the dropped last section is gone
        assert!(remapped.plays(0));
        assert!(!remapped.plays(1));

        // N = 4 -> 9: a single section remains
        let remapped = pattern.remapped(4, 9);
        assert_eq!(remapped.steps.len(), 9);
        assert_eq!(remapped.sections, 1);
    }

    #[test]
    fn play_pattern_remap_shrinks_each_section() {
        // N = 5 -> 3: the last two steps of each section are removed
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(10, &[0, 6]),
            sections: 2,
        };
        let remapped = pattern.remapped(5, 3);
        assert_eq!(remapped.steps, steps(6, &[0, 4]));
        assert_eq!(remapped.sections, 2);
    }

    #[test]
    fn play_pattern_remap_checks_the_first_step_when_it_would_be_empty() {
        // Growing 4-step sections drops the last one, which held the only
        // checked step: the remaining pattern is empty and gets its first
        // step checked
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(16, &[15]),
            sections: 4,
        };
        let remapped = pattern.remapped(4, 5);
        assert!(remapped.steps[0]);
        assert!(remapped.steps.iter().skip(1).all(|step| !step));

        // Shrinking drops the checked last steps of a section
        let pattern = PlayPattern {
            enabled: true,
            steps: steps(4, &[3]),
            sections: 1,
        };
        let remapped = pattern.remapped(4, 3);
        assert_eq!(remapped.steps, steps(3, &[0]));
    }
}
