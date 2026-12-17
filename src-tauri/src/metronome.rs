use image::{DynamicImage, GenericImageView};
use serde::Serialize;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::config::ConfigState;
use crate::error::{err, AppError};
use crate::gate::{GateArticulation, GateOff, GateState, NoteMessage};
use crate::locks::MutexExt;
use crate::midi;
use crate::profiling;
use crate::state::{
    AccentLevel, AccentLevels, ArticulationState, CachedSequence, ImageState, LaunchQuantize,
    MidiState, NoteLength, NoteMapping, Playback, ReadingDirection, RowRun, Scale, Synth,
    SynthConfig, SynthMode, SynthPlaybackState, SynthState, SynthStateEvent, TimeSignature, Zone,
};

// ---------------------------------------------------------------------------
// Event payloads
// ---------------------------------------------------------------------------
// Typed contracts for the events the backend emits, so the frontend's
// expected shape is stated in one place instead of ad-hoc json! values.

/// Payload of `synth-pixel-tick`: the state of one played pixel. Mono and
/// poly shapes coexist — `note`/`raw_note`/`hue` are set in monophonic
/// mode, `voices` in polyphonic mode, and the irrelevant optionals are
/// omitted from the JSON. `hue` is also absent for a pixel that has none at
/// all (grey, black, white), which the mapping then places mid-range.
#[derive(Serialize, Clone)]
pub struct PixelTick {
    pub id: u32,
    pub cursor: usize,
    pub w: usize,
    pub h: usize,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub brightness_level: u8,
    pub velocity: u8,
    pub mode: SynthMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_note: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hue: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voices: Option<Vec<VoiceTick>>,
    pub muted: bool,
    /// Step of the play pattern that was just played, when the pattern is
    /// enabled (the UI highlights it). Absent when the pattern is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern_step: Option<usize>,
}

/// One R/G/B voice of a polyphonic `PixelTick`.
#[derive(Serialize, Clone)]
pub struct VoiceTick {
    pub enabled: bool,
    pub note: u8,
    pub raw_note: u8,
    pub muted: bool,
}

/// Payload of `synth-pixel-upcoming`: announces the next step, with the
/// absolute instant it is due. Emitted at step N for step N+1 on every step
/// (rests included), it lets the frontend draw the cursor and the card's
/// play-pattern halo slightly ahead of the sound. The `synth-pixel-tick` that
/// follows remains authoritative: it corrects the display if the announced
/// state differs from the played one (live zone edits, a sequence change, a
/// lost announcement).
#[derive(Serialize, Clone)]
pub struct PixelUpcoming {
    pub id: u32,
    /// Pixel the next step displays, drawn ahead of the sound. `None` when the
    /// next step is a rest: the cursor then stays on its current pixel.
    pub cursor: Option<usize>,
    pub w: usize,
    pub h: usize,
    /// Absolute due instant of the announced step, epoch ms (f64), derived
    /// from the planned wake timeline — never a relative delay.
    pub due_at_ms: f64,
    /// Current duration of one step, in ms, recomputed on every emission (the
    /// tempo can change between two steps, notably in DAW sync mode).
    pub step_ms: f64,
    /// Monotonic per-synth counter (loss / reordering detection).
    pub seq: u64,
    /// Play-pattern step the next step reaches, when the pattern is enabled:
    /// the card moves its step halo with the same lead as the cursor.
    pub pattern_step: Option<usize>,
}

/// Payload of `synth-play-pattern-step`: the pattern step reached on a rest
/// (a played step carries the same index in `synth-pixel-tick`). It lets the
/// UI move the pattern halo on every step, including the ones that play
/// nothing.
#[derive(Serialize, Clone)]
pub struct PlayPatternStep {
    pub id: u32,
    pub step: usize,
}

/// Payload of `synth-stopped`.
#[derive(Serialize, Clone)]
pub struct SynthStopped {
    pub id: u32,
}

/// Payload of `metronome-tick`: the beat the metronome has just reached,
/// reported on every beat of the current time signature (the beat unit is
/// the signature's denominator note). `seq` is the monotonically increasing
/// sequence number of the beat event: the frontend uses it to ignore stale
/// events (it survives a time-signature change and the DAW transport
/// re-anchor, unlike `beat` or `wake`). `beat` is the beat index at the
/// current beat unit since the metronome started (or engaged an external
/// clock — see `run_metronome`); unlike `seq` it moves backwards when the
/// denominator shrinks, so it must not be used for ordering. `beat_in_bar`
/// is the 0-based slot in the measure and `downbeat` whether it is beat 1.
/// Drives the LED, the circular beat indicator and the blinking of the armed
/// synths.
#[derive(Serialize, Clone)]
pub struct MetronomeBeat {
    pub seq: u64,
    pub beat: u64,
    pub beat_in_bar: u64,
    pub beats_per_bar: u64,
    pub downbeat: bool,
}

/// Payload of `metronome-upcoming`: the next beat boundary, announced in
/// advance with its absolute due instant so the frontend can light its LED /
/// beat ring slightly ahead of the sound — the same trick `synth-pixel-upcoming`
/// plays for the playback cursor. Emitted on each beat boundary for the
/// following one; the authoritative `metronome-tick` still corrects the
/// display.
#[derive(Serialize, Clone)]
pub struct MetronomeUpcoming {
    /// Sequence number of the announced beat (the one its tick will carry):
    /// the monotonic ordering key shared with `MetronomeBeat::seq`.
    pub seq: u64,
    pub beat: u64,
    pub beat_in_bar: u64,
    pub beats_per_bar: u64,
    /// Absolute due instant of the announced beat, epoch ms (f64), derived
    /// from the planned wake timeline — never a relative delay.
    pub due_at_ms: f64,
    /// Current duration of one beat unit, in ms, recomputed on every emission
    /// (the tempo can change between two beats, notably in DAW sync mode).
    pub step_ms: f64,
}

/// Payload of `metronome-sync`: only the fields relevant to the transition
/// are set (all optional, absent from the JSON when `None`).
#[derive(Serialize, Clone, Default)]
pub struct MetronomeSync {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bpm: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master: Option<bool>,
}

/// Computes the perceived brightness of an RGBA pixel (Rec.601 formula), 0.0–255.0.
/// Also used by the highlight visualization (`highlight.rs`), which must
/// paint each pixel with the duration the engine will derive from it.
pub(crate) fn pixel_luma(r: u8, g: u8, b: u8) -> f32 {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
}

/// Computes the hue of an RGB pixel using the HSL color model, in degrees (0.0–360.0).
/// An achromatic pixel (pure gray, r=g=b — so black and white too) has no hue
/// at all: `None` says so instead of pretending it is red, which would make a
/// grayscale image repeat the lowest note forever (see `mono_note_for`).
/// Also used by the highlight visualization (`highlight.rs`), so the colors it
/// paints and the notes the engine plays come from the same hue.
pub(crate) fn pixel_hue(r: u8, g: u8, b: u8) -> Option<f32> {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    if delta.abs() < f32::EPSILON {
        return None; // gray: hue undefined
    }

    let hue = if max == r {
        60.0 * (((g - b) / delta) % 6.0)
    } else if max == g {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };

    Some(if hue < 0.0 { hue + 360.0 } else { hue })
}

/// Maps a hue (0–360°) to a MIDI note 0–127.
fn hue_to_midi_note(hue: f32) -> u8 {
    ((hue / 360.0) * 127.0).round().clamp(0.0, 127.0) as u8
}

/// Maps a color channel value (0–255) to a MIDI note 0–127.
fn channel_to_midi_note(value: u8) -> u8 {
    ((value as f32 / 255.0) * 127.0).round() as u8
}

/// Maps a brightness value (0–255) to a MIDI level 0–127 (used for the
/// brightness→note-length mapping, independently of the note played).
pub(crate) fn luma_to_level(luma: f32) -> u8 {
    ((luma / 255.0) * 127.0).round() as u8
}

/// Computes the HSL saturation of an RGB pixel, in 0.0–255.0.
fn pixel_saturation(r: u8, g: u8, b: u8) -> f32 {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    if max <= f32::EPSILON {
        0.0 // black: saturation undefined
    } else {
        delta / max * 255.0
    }
}

/// Maps a saturation value (0–255) to a MIDI velocity between
/// `velocity_min` and `velocity_max` (the more saturated the pixel, the
/// stronger the velocity: achromatic areas are played delicately, vivid
/// colors with more intensity). The bounds therefore define the velocity
/// range, not a silence threshold.
///
/// Two mappings share these bounds:
/// - relative (velocity_relative = true): the saturation is rescaled
///   onto [min, max], so the whole range is used whatever the image — with
///   [`RELATIVE_VELOCITY_FLOOR`] as its actual floor, a velocity of 1 being
///   inaudible on most instruments;
/// - clamp (velocity_relative = false): the velocity is computed on the
///   native full range 1–127, then values outside [min, max] are brought
///   to the nearest bound (a floor/ceiling filter, no compression).
fn saturation_to_velocity(
    saturation: f32,
    velocity_min: u8,
    velocity_max: u8,
    velocity_relative: bool,
) -> u8 {
    let lo = velocity_min.min(126);
    let hi = velocity_max.clamp(lo, 127);
    // The relative mapping never squeezes the quietest notes below an audible
    // velocity: a fully desaturated pixel (grey, black, white) would otherwise
    // play at velocity 1, i.e. silence on most instruments. A ceiling the user
    // set below the floor still wins.
    let floor = lo.max(RELATIVE_VELOCITY_FLOOR).min(hi);
    let (low, v) = if velocity_relative {
        // Rescale: saturation 0 → the floor, 255 → max
        (
            floor,
            floor as f32 + (saturation / 255.0) * (hi - floor) as f32,
        )
    } else {
        // Native full range, clamped afterwards (the historical behavior: a
        // window starting at 0 still reaches velocity 1)
        (lo.max(1), 1.0 + (saturation / 255.0) * 126.0)
    };
    v.round().clamp(low as f32, hi as f32) as u8
}

/// Quietest velocity the relative mapping produces, whatever the configured
/// minimum: MIDI's velocity 1 is silence on most instruments, and the relative
/// mode is meant to span "delicate to intense", not "inaudible to intense".
const RELATIVE_VELOCITY_FLOOR: u8 = 8;

/// Whether a step sounds nothing at all: a pixel silenced by hand (a silence
/// zone), a fully transparent pixel (there is nothing there to play), or a
/// chance draw that skipped this pass. The playhead still travels over it.
fn is_silent(manual_mute: bool, alpha: u8, config: &SynthConfig) -> bool {
    manual_mute || alpha == 0 || chance_silences(config)
}

/// Velocity of a pixel: its saturation, faded by its alpha (a half-transparent
/// pixel is half as present), mapped onto the synth's velocity range and then
/// scaled by the measure accent.
fn pixel_velocity(r: u8, g: u8, b: u8, alpha: u8, config: &SynthConfig, accent: u8) -> u8 {
    let saturation = pixel_saturation(r, g, b) * (alpha as f32 / 255.0);
    apply_accent(
        saturation_to_velocity(
            saturation,
            config.velocity_min,
            config.velocity_max,
            config.velocity_relative,
        ),
        accent,
    )
}

/// MIDI messages and playback flags of one step's articulation. The caller
/// either applies it immediately or defers it (per-synth note offset).
struct ArticulationPlan {
    messages: Vec<NoteMessage>,
    state: ArticulationState,
}

impl ArticulationPlan {
    fn has_note_ons(&self) -> bool {
        self.messages
            .iter()
            .any(|message| matches!(message, NoteMessage::On { .. }))
    }
}

/// One outgoing MIDI note message, with the routing captured at the instant it
/// was decided (a command changing the port or the channel in the meantime
/// cannot redirect it, and cannot race the flush either: both take the synth
/// lock).
struct QueuedNote {
    port: usize,
    channel: u8,
    message: NoteMessage,
}

/// A UI event produced by a wake, kept as a typed payload until it is emitted.
enum WakeEvent {
    Tick(PixelTick),
    Upcoming(PixelUpcoming),
    PatternStep(PlayPatternStep),
    Stopped(SynthStopped),
    State(SynthStateEvent),
}

/// Outbound work of one metronome wake: the notes the step decided to send and
/// the UI events it produced.
///
/// The split matters. The **events** are flushed after the image and synth
/// locks are released: emitting a Tauri event (payload serialization + webview
/// dispatch) under those locks made the tick's critical section as long as a
/// wake, which is what starved the gate scheduler and every command.
///
/// The **notes** stay inside the critical section on purpose: a routing change,
/// a stop or a kill switch taking the synth lock between the flag update
/// (`ArticulationState::apply`) and the send would release a note that has not
/// been started yet, and the queued Note On would then land on a channel or a
/// port nothing tracks any more — a stuck note. Queueing them still keeps the
/// planning code free of MIDI side effects and the send order explicit.
///
/// The buffer is reused across wakes: nothing is allocated per wake.
#[derive(Default)]
struct WakeOutput {
    notes: Vec<QueuedNote>,
    events: Vec<WakeEvent>,
}

impl WakeOutput {
    fn clear(&mut self) {
        self.notes.clear();
        self.events.clear();
    }

    /// Queues the planned messages in order (every Note Off before the
    /// Note Ons).
    fn push_messages(&mut self, port: usize, channel: u8, messages: &[NoteMessage]) {
        self.notes
            .extend(messages.iter().map(|&message| QueuedNote {
                port,
                channel,
                message,
            }));
    }

    fn push_off(&mut self, port: usize, channel: u8, note: u8) {
        self.notes.push(QueuedNote {
            port,
            channel,
            message: NoteMessage::Off { note },
        });
    }

    fn stopped(&mut self, id: u32) {
        self.events.push(WakeEvent::Stopped(SynthStopped { id }));
    }

    /// Sends the queued MIDI messages, in the order they were planned
    /// (every Note Off before the Note Ons of a step). Called with the synth
    /// lock still held: see the type documentation.
    fn flush_notes(&mut self, midi: &MidiState) {
        for queued in self.notes.drain(..) {
            // Profiling-only timing of the send (a no-op otherwise).
            let sent_at = profiling::stamp();
            match queued.message {
                NoteMessage::On { note, velocity } => {
                    midi.note_on(queued.port, queued.channel, note, velocity);
                }
                NoteMessage::Off { note } => {
                    midi.note_off(queued.port, queued.channel, note);
                }
            }
            profiling::record_midi_send(sent_at.elapsed());
        }
    }

    /// Emits the queued UI events, in the order they were produced.
    fn flush_events(&mut self, app: &AppHandle) {
        self.events.drain(..).for_each(|event| match event {
            WakeEvent::Tick(payload) => {
                profiling::record_event("synth-pixel-tick", &payload);
                let _ = app.emit("synth-pixel-tick", payload);
            }
            WakeEvent::Upcoming(payload) => {
                profiling::record_event("synth-pixel-upcoming", &payload);
                let _ = app.emit("synth-pixel-upcoming", payload);
            }
            WakeEvent::PatternStep(payload) => {
                profiling::record_event("synth-play-pattern-step", &payload);
                let _ = app.emit("synth-play-pattern-step", payload);
            }
            WakeEvent::Stopped(payload) => {
                profiling::record_event("synth-stopped", &payload);
                let _ = app.emit("synth-stopped", payload);
            }
            WakeEvent::State(payload) => {
                profiling::record_event("synth-state", &payload);
                let _ = app.emit("synth-state", payload);
            }
        });
    }
}

/// Applies a plan immediately: playback flags, MIDI messages, and the note
/// generation bump that cancels any deferred Note Off of the previous note.
/// The messages are queued so the caller sends them at a single, explicit
/// point (see [`WakeOutput`]).
fn apply_plan(synth: &mut Synth, plan: ArticulationPlan, out: &mut WakeOutput) {
    plan.state.apply(&mut synth.playback);
    out.push_messages(synth.config.midi_port, synth.config.channel, &plan.messages);
    if plan.has_note_ons() {
        synth.playback.note_generation = synth.playback.note_generation.wrapping_add(1);
    }
}

/// Plans a pixel in monophonic mode: the hue (shifted by hue_shift)
/// determines a single note. `retrigger` forces a note re-articulation on
/// every pixel (used when note lengths are enabled, where each pixel is a
/// distinct note of a fixed duration, disabling the legato sustain).
/// `manual_mute` silences the pixel by hand (rest): no note is sounded,
/// like a manually silenced pixel.
#[allow(clippy::too_many_arguments)] // flat by design: the pixel context is threaded explicitly
fn plan_monophonic(
    synth: &Synth,
    note_range_bounds: &[(u8, u8); 3],
    r: u8,
    g: u8,
    b: u8,
    velocity: u8,
    payload: &mut PixelTick,
    retrigger: bool,
    manual_mute: bool,
) -> ArticulationPlan {
    let hue = pixel_hue(r, g, b);
    let raw_note = hue_to_midi_note(shifted_hue_degrees(&synth.config, hue));
    // Rescale the hue proportionally across the enabled MIDI range filters
    // (the historical mapping), or use the sector mapping: both end with the
    // synth's scale quantization when it is not chromatic.
    let effective_note = mono_note_for(
        &synth.config,
        hue,
        note_range_bounds,
        &synth.config.mono_note_range,
    );

    let in_range = !manual_mute;

    // We only (re)trigger MIDI if the note actually changes or if its
    // audible status (muted / not muted) changes. Otherwise we let the
    // current note keep sounding without interruption (legato).
    let note_changed = effective_note != synth.playback.note || retrigger;
    let needs_off = synth.playback.note_is_on && (note_changed || !in_range);
    let needs_on = in_range && (!synth.playback.note_is_on || note_changed);

    let mut messages = Vec::new();
    if needs_off {
        messages.push(NoteMessage::Off {
            note: synth.playback.note,
        });
    }
    if needs_on {
        messages.push(NoteMessage::On {
            note: effective_note,
            velocity,
        });
    }

    let note_is_on = if needs_on {
        true
    } else if needs_off {
        false
    } else {
        synth.playback.note_is_on
    };

    payload.note = Some(effective_note);
    payload.raw_note = Some(raw_note);
    // Reported as-is: `None` says the pixel has no hue at all.
    payload.hue = hue;
    payload.muted = !in_range;

    ArticulationPlan {
        messages,
        state: ArticulationState::Mono {
            note: effective_note,
            note_is_on,
            active_note: in_range,
        },
    }
}

/// Plans a pixel in polyphonic mode: each enabled R/G/B channel generates
/// its own independent note, forming a chord of 1 to 3 notes. `retrigger`
/// forces a re-articulation of every enabled voice on each pixel (used when
/// note lengths are enabled, see `plan_monophonic`). `manual_mute` silences
/// the pixel by hand (rest): no voice is sounded, like a manually silenced
/// pixel.
#[allow(clippy::too_many_arguments)] // flat by design: the pixel context is threaded explicitly
fn plan_polyphonic(
    synth: &Synth,
    note_range_bounds: &[(u8, u8); 3],
    r: u8,
    g: u8,
    b: u8,
    velocity: u8,
    payload: &mut PixelTick,
    retrigger: bool,
    manual_mute: bool,
) -> ArticulationPlan {
    let channel_values = [r, g, b];
    let global_in_range = !manual_mute;

    // Pitch of each voice: rescale the channel value proportionally across
    // this voice's enabled range filters, then quantize to the synth's
    // scale (the pitch rises gradually from the low to the high bound of
    // the allowed range as the channel value increases, landing only on
    // scale degrees). `None` = the voice is silent on this pixel.
    let mut notes = [0u8; 3];
    let mut desired = [None; 3];
    for (i, &value) in channel_values.iter().enumerate() {
        notes[i] = effective_note_for(
            &synth.config,
            value as f32 / 255.0,
            note_range_bounds,
            &synth.config.voice_note_ranges[i],
        );
        if synth.config.channel_enabled[i] && global_in_range {
            desired[i] = Some(notes[i]);
        }
    }

    let plan = plan_poly_voices(&synth.playback.poly_voices, desired, retrigger);
    let mut messages = Vec::with_capacity(plan.note_offs.len() + plan.note_ons.len());
    for &note in &plan.note_offs {
        messages.push(NoteMessage::Off { note });
    }
    for &note in &plan.note_ons {
        messages.push(NoteMessage::On { note, velocity });
    }

    let voices_payload = (0..3)
        .map(|i| VoiceTick {
            enabled: synth.config.channel_enabled[i],
            note: notes[i],
            raw_note: channel_to_midi_note(channel_values[i]),
            muted: desired[i].is_none(),
        })
        .collect();

    payload.voices = Some(voices_payload);
    payload.muted = !global_in_range;

    ArticulationPlan {
        messages,
        state: ArticulationState::Poly {
            notes,
            sounding: plan.sounding,
            active_note: plan.sounding.iter().any(|&on| on),
        },
    }
}

/// MIDI messages of one polyphonic step, and the resulting `note_is_on`
/// flag of each R/G/B voice.
#[derive(Debug, PartialEq, Eq)]
struct PolyPlan {
    note_offs: Vec<u8>,
    note_ons: Vec<u8>,
    sounding: [bool; 3],
}

/// Plans the MIDI messages of a polyphonic step from the voices' current
/// state and the pitch each one wants to sound (`None` = silent). All the
/// voices share one MIDI channel, so a pitch wanted by several voices is
/// played only once: one Note On, owned by a single voice (the one already
/// holding it when sustained, else the first). Two Note Ons of the same
/// pitch on one channel would otherwise be cut together by the first Note
/// Off, leaving the other voice believing its note still sounds.
///
/// A pitch that keeps sounding is held without re-articulation (legato),
/// unless `retrigger` forces a fresh attack (note lengths, gated
/// pizzicato). Every Note Off is sent before the Note Ons.
fn plan_poly_voices(
    voices: &[crate::state::ChannelVoice; 3],
    desired: [Option<u8>; 3],
    retrigger: bool,
) -> PolyPlan {
    let mut plan = PolyPlan {
        note_offs: Vec::new(),
        note_ons: Vec::new(),
        sounding: [false; 3],
    };
    let wanted = |note: u8| desired.contains(&Some(note));

    // Pitches currently sounding (deduplicated: legacy state may hold the
    // same pitch on two voices, a single Note Off releases both)
    let mut held: Vec<u8> = Vec::new();
    for voice in voices.iter().filter(|v| v.note_is_on) {
        if !held.contains(&voice.note) {
            held.push(voice.note);
        }
    }

    // Release what is no longer wanted, or everything on a retrigger
    for &note in &held {
        if retrigger || !wanted(note) {
            plan.note_offs.push(note);
        }
    }

    // Assign each wanted pitch to a single owner voice
    let mut assigned: Vec<u8> = Vec::new();
    // Sustained pitches first stay with the voice already holding them
    for (i, voice) in voices.iter().enumerate() {
        let Some(note) = desired[i] else { continue };
        if !retrigger && voice.note_is_on && voice.note == note && !assigned.contains(&note) {
            plan.sounding[i] = true;
            assigned.push(note);
        }
    }
    for (i, wanted_note) in desired.iter().enumerate() {
        let Some(note) = *wanted_note else { continue };
        if assigned.contains(&note) {
            continue;
        }
        plan.sounding[i] = true;
        assigned.push(note);
        // Held by another voice and not released above: it keeps sounding,
        // only its owner changes
        let still_held = held.contains(&note) && !plan.note_offs.contains(&note);
        if !still_held {
            plan.note_ons.push(note);
        }
    }
    plan
}

/// True when the pixel at (x, y) is covered by one of the given zones
/// (connected components, same convention as build_pixel_sequence).
fn pixel_in_zones(zones: &[Zone], x: u32, y: u32) -> bool {
    zones.iter().any(|z| z.contains(x, y))
}

/// The runs of a zone clipped to the image bounds (defensive: zones are
/// normally already inside the grid, the frontend clips on its side).
fn clamped_runs(zone: &Zone, width: usize, height: usize) -> Vec<RowRun> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    zone.runs
        .iter()
        .filter_map(|r| {
            let y = r.y as usize;
            if y >= height || (r.x0 as usize) >= width {
                return None;
            }
            let x1 = (r.x1 as usize).min(width - 1) as u32;
            Some(RowRun { x1, ..*r })
        })
        .collect()
}

/// Pushes the pixels of a rectangle in a spiral order, from its
/// top-left corner toward its center: clockwise (`Spiral`, first step
/// to the right) or counterclockwise (`SpiralReverse`, first step
/// downward). The bounds shrink after each side; each loop iteration
/// must re-check them because odd-sized edges meet in the middle.
fn push_spiral_rect(
    sequence: &mut Vec<usize>,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    width: usize,
    clockwise: bool,
) {
    let (mut left, mut top, mut right, mut bottom) = (x0, y0, x1, y1);
    while left < right && top < bottom {
        if clockwise {
            for x in left..right {
                sequence.push(top * width + x);
            }
            top += 1;
            for y in top..bottom {
                sequence.push(y * width + right - 1);
            }
            right -= 1;
            if top < bottom {
                for x in (left..right).rev() {
                    sequence.push((bottom - 1) * width + x);
                }
                bottom -= 1;
            }
            if left < right {
                for y in (top..bottom).rev() {
                    sequence.push(y * width + left);
                }
                left += 1;
            }
        } else {
            for y in top..bottom {
                sequence.push(y * width + left);
            }
            left += 1;
            for x in left..right {
                sequence.push((bottom - 1) * width + x);
            }
            bottom -= 1;
            if left < right {
                for y in (top..bottom).rev() {
                    sequence.push(y * width + right - 1);
                }
                right -= 1;
            }
            if top < bottom {
                for x in (left..right).rev() {
                    sequence.push(top * width + x);
                }
                top += 1;
            }
        }
    }
}

/// Builds the flat, ordered list of pixel indices covered by the synth's
/// zones (connected components). By default each component is read in
/// full, one after the other in creation order (ties broken by the
/// top-left corner), following the reading direction: run by run for
/// the horizontal directions, column by column for the vertical ones,
/// and with a spiral over the component's bounding box (filtered to its
/// exact cells) for the two spiral directions. With `sorted` the pixels
/// of all zones are merged and ordered by their absolute position in
/// the image (in the reading direction) — one continuous sweep instead
/// of per-component blocks — except for the spiral directions, where
/// the spiral is computed globally over the whole selection (bounding
/// box spiral, filtered to the selected pixels, deduplicated): a
/// scattered selection then reads in a seemingly random yet
/// reproducible order. An empty zone list yields an empty sequence
/// (nothing selected); zones are clipped to the image bounds.
pub(crate) fn build_pixel_sequence(
    zones: &[Zone],
    width: usize,
    height: usize,
    direction: ReadingDirection,
    sorted: bool,
) -> Vec<usize> {
    let mut sequence = Vec::new();

    // Canonical reading order of the components: creation order, then
    // top-left corner
    let mut ordered: Vec<&Zone> = zones.iter().collect();
    ordered.sort_by_key(|z| (z.order, z.top_left()));

    // The runs of every zone, clipped to the image (the defensive clamp
    // of the historical rectangle iteration)
    let per_zone: Vec<Vec<RowRun>> = ordered
        .iter()
        .map(|z| clamped_runs(z, width, height))
        .collect();

    // All the selected pixels of a run list, as absolute indices
    fn runs_pixels(runs: &[RowRun], width: usize) -> impl Iterator<Item = usize> + '_ {
        runs.iter().flat_map(move |r| {
            ((r.x0 as usize)..=(r.x1 as usize)).map(move |x| r.y as usize * width + x)
        })
    }

    // Column-major view of a run list: per column (ascending), the rows
    // covering it (ascending) — the transpose of the runs. Used by the
    // vertical reading directions, like the historical column-by-column
    // iteration over rectangles.
    let column_runs = |runs: &[RowRun]| -> BTreeMap<usize, Vec<usize>> {
        let mut by_col: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for r in runs {
            for x in (r.x0 as usize)..=(r.x1 as usize) {
                by_col.entry(x).or_default().push(r.y as usize);
            }
        }
        by_col
    };

    match direction {
        ReadingDirection::Spiral | ReadingDirection::SpiralReverse => {
            let clockwise = direction == ReadingDirection::Spiral;
            if sorted {
                // Global spiral: sweep the bounding box of every zone,
                // keeping only the selected pixels (deduplicated — a pixel
                // covered by overlapping zones would otherwise break the
                // spiral)
                let selected: HashSet<usize> = per_zone
                    .iter()
                    .flat_map(|runs| runs_pixels(runs, width))
                    .collect();
                if selected.is_empty() {
                    return sequence;
                }
                // Bounding box of the zones (the sweep may cover unselected
                // pixels; membership filtering happens afterwards)
                let left = per_zone
                    .iter()
                    .flat_map(|runs| runs.iter().map(|r| r.x0 as usize))
                    .min()
                    .unwrap_or(0);
                let right = per_zone
                    .iter()
                    .flat_map(|runs| runs.iter().map(|r| r.x1 as usize + 1))
                    .max()
                    .unwrap_or(0);
                let top = per_zone
                    .iter()
                    .flat_map(|runs| runs.iter().map(|r| r.y as usize))
                    .min()
                    .unwrap_or(0);
                let bottom = per_zone
                    .iter()
                    .flat_map(|runs| runs.iter().map(|r| r.y as usize + 1))
                    .max()
                    .unwrap_or(0);
                let mut spiral = Vec::with_capacity(selected.len());
                push_spiral_rect(&mut spiral, left, top, right, bottom, width, clockwise);
                sequence = spiral
                    .into_iter()
                    .filter(|p| selected.contains(p))
                    .collect();
            } else {
                // Per-component spiral over the component's bounding box,
                // filtered to its exact cells — the generalization of the
                // historical per-rectangle spiral
                for runs in &per_zone {
                    if runs.is_empty() {
                        continue;
                    }
                    let selected: HashSet<usize> = runs_pixels(runs, width).collect();
                    let left = runs.iter().map(|r| r.x0 as usize).min().unwrap();
                    let right = runs.iter().map(|r| r.x1 as usize + 1).max().unwrap();
                    let top = runs.iter().map(|r| r.y as usize).min().unwrap();
                    let bottom = runs.iter().map(|r| r.y as usize + 1).max().unwrap();
                    let mut spiral = Vec::with_capacity(selected.len());
                    push_spiral_rect(&mut spiral, left, top, right, bottom, width, clockwise);
                    sequence.extend(spiral.into_iter().filter(|p| selected.contains(p)));
                }
            }
            return sequence;
        }
        ReadingDirection::LeftToRight => {
            for runs in &per_zone {
                sequence.extend(runs_pixels(runs, width));
            }
        }
        ReadingDirection::RightToLeft => {
            for runs in &per_zone {
                for r in runs {
                    for x in ((r.x0 as usize)..=(r.x1 as usize)).rev() {
                        sequence.push(r.y as usize * width + x);
                    }
                }
            }
        }
        ReadingDirection::TopToBottom => {
            for runs in &per_zone {
                for (x, rows) in column_runs(runs) {
                    for &y in &rows {
                        sequence.push(y * width + x);
                    }
                }
            }
        }
        ReadingDirection::BottomToTop => {
            for runs in &per_zone {
                for (x, rows) in column_runs(runs) {
                    for &y in rows.iter().rev() {
                        sequence.push(y * width + x);
                    }
                }
            }
        }
    }

    // Sorted reading: order the pixels of every zone by their absolute
    // position in the image, following the reading direction. The pixel
    // index is y * width + x, so the (row, column) and (column, row)
    // lexicographic orders (with the appropriate direction reversed) give
    // the four sweeps directly.
    if sorted {
        match direction {
            ReadingDirection::LeftToRight => sequence.sort_unstable(),
            ReadingDirection::RightToLeft => {
                sequence.sort_unstable_by_key(|&p| (p / width, std::cmp::Reverse(p % width)))
            }
            ReadingDirection::TopToBottom => {
                sequence.sort_unstable_by_key(|&p| (p % width, p / width))
            }
            ReadingDirection::BottomToTop => {
                sequence.sort_unstable_by_key(|&p| (p % width, std::cmp::Reverse(p / width)))
            }
            ReadingDirection::Spiral | ReadingDirection::SpiralReverse => {
                unreachable!("handled above")
            }
        }
    }
    sequence
}

/// Computes the sequence index of the pixel currently under the synth's
/// playhead, once its sequence has changed (zones edited, sorted reading
/// or reading direction changed): keeps the playhead on the same pixel
/// instead of restarting at the beginning. When that pixel is no longer
/// selected, the playhead continues on the next still-selected pixel of
/// the old reading order (in its travel direction, wrapping around), and
/// only restarts at the beginning when nothing of the old sequence
/// survives (or when either sequence is empty).
#[allow(clippy::too_many_arguments)] // flat by design: the pixel context is threaded explicitly
pub(crate) fn remapped_cursor(
    synth: &Synth,
    old_zones: &[Zone],
    new_zones: &[Zone],
    old_sorted: bool,
    new_sorted: bool,
    old_direction: ReadingDirection,
    new_direction: ReadingDirection,
    width: usize,
    height: usize,
) -> usize {
    let old_seq = build_pixel_sequence(old_zones, width, height, old_direction, old_sorted);
    if old_seq.is_empty() {
        return 0;
    }
    let new_seq = build_pixel_sequence(new_zones, width, height, new_direction, new_sorted);
    if new_seq.is_empty() {
        return 0;
    }
    // Index of every selected pixel in the new sequence: O(1) lookups
    // keep the walk below linear
    let index_of: HashMap<usize, usize> =
        new_seq.iter().enumerate().map(|(i, &p)| (p, i)).collect();
    let len = old_seq.len();
    let pos = synth.playback.cursor % len;
    // Same pixel still selected: the playhead stays exactly where it is
    if let Some(&idx) = index_of.get(&old_seq[pos]) {
        return idx;
    }
    // Playhead pixel deselected: walk the old sequence in the synth's
    // travel direction (a back-and-forth synth may be travelling
    // backwards) and land on the first still-selected pixel, wrapping
    // around like the looping playhead
    let step = if synth.playback.play_forward {
        1
    } else {
        len - 1
    };
    let mut i = (pos + step) % len;
    for _ in 0..len - 1 {
        if let Some(&idx) = index_of.get(&old_seq[i]) {
            return idx;
        }
        i = (i + step) % len;
    }
    // Nothing of the old sequence survives: start the new reading at its
    // beginning
    0
}

/// Whether the pixel's articulation must force a re-articulation (Note Off
/// of the previous note + Note On of the new one) even when the note did not
/// change. Note lengths already retrigger every pixel, unless the legato tie
/// is on (identical consecutive notes are then held as one). Pizzicato
/// without a minimum gate retriggers through its immediate Note Off clearing
/// `note_is_on`; pizzicato with a gate keeps `note_is_on` set until the
/// scheduled Note Off, so it must force the retrigger explicitly.
fn articulation_retrigger(
    note_lengths_enabled: bool,
    note_sustain: bool,
    note_legato: bool,
    gate_ms: u32,
) -> bool {
    (note_lengths_enabled && !note_legato) || (!note_sustain && gate_ms > 0)
}

/// Queues a deferred Note Off, after `delay`, for every note the synth is
/// currently sounding (see gate.rs). Cancelled automatically if a newer
/// articulation or a release bumps the note generation in the meantime.
fn schedule_note_offs(app: &AppHandle, synth: &Synth, delay: Duration, skip_if_playing: bool) {
    let mono = synth.playback.note_is_on.then_some(synth.playback.note);
    let poly: Vec<u8> = synth
        .playback
        .poly_voices
        .iter()
        .filter(|voice| voice.note_is_on)
        .map(|voice| voice.note)
        .collect();
    if mono.is_none() && poly.is_empty() {
        return;
    }
    app.state::<GateState>().schedule(GateOff {
        synth_uid: synth.uid,
        generation: synth.playback.note_generation,
        port: synth.config.midi_port,
        channel: synth.config.channel,
        mono,
        poly,
        deadline: Instant::now() + delay,
        skip_if_playing,
    });
}

/// Delay of the per-synth note offset: `percent` % of the synth's own step —
/// the interval between two of its steps, i.e. `step_beats` beats of its own
/// tempo (the pixel's note length; one beat when note lengths are off) divided
/// by its tempo ratio. Deriving it from that real interval, and not from a bare
/// metronome beat, is what keeps the delay strictly shorter than the step for
/// every note length: a deferred articulation is always sent before the next
/// one is planned, so a pending batch is never superseded (which would drop
/// its Note Ons and, worse, the Note Offs it carries). Rounded to the
/// nanosecond; 0 % is exactly zero.
fn note_offset_delay(percent: u8, beat_ns: u64, step_ratio: f64, step_beats: f64) -> Duration {
    let ratio = if step_ratio.is_finite() && step_ratio > 0.0 {
        step_ratio
    } else {
        1.0
    };
    let beats = if step_beats.is_finite() && step_beats > 0.0 {
        step_beats
    } else {
        1.0
    };
    let step_ns = beat_ns as f64 * beats / ratio;
    let delay_ns = step_ns * percent.min(50) as f64 / 100.0;
    Duration::from_nanos(delay_ns.round().max(0.0) as u64)
}

/// Queues the Note Off of a deferred articulation from its resulting state
/// (the live flags are not updated yet: they are applied with the delayed
/// messages). Used by the pizzicato gate and the manual step.
#[allow(clippy::too_many_arguments)] // flat by design: the routing and state are threaded explicitly
fn schedule_state_note_offs(
    app: &AppHandle,
    synth_uid: u64,
    generation: u32,
    port: usize,
    channel: u8,
    state: &ArticulationState,
    delay: Duration,
    skip_if_playing: bool,
) {
    let (mono, poly) = state.gate_notes();
    if mono.is_none() && poly.is_empty() {
        return;
    }
    app.state::<GateState>().schedule(GateOff {
        synth_uid,
        generation,
        port,
        channel,
        mono,
        poly,
        deadline: Instant::now() + delay,
        skip_if_playing,
    });
}

/// Global configuration values read by every step, snapshotted once per
/// wake before the image and synth locks are taken: the config lock is
/// never held under them (see locks.rs), so a config save on disk can no
/// longer stall the tick.
#[derive(Clone, Copy)]
struct TickConfig {
    note_range_bounds: [(u8, u8); 3],
    gate_ms: u32,
    time_signature: TimeSignature,
    accent_levels: AccentLevels,
    launch_quantize: LaunchQuantize,
    /// Duration of one beat of the metronome, in nanoseconds (the unit the
    /// synth step is derived from for the note offset).
    beat_ns: u64,
}

impl TickConfig {
    fn read(app: &AppHandle) -> Self {
        let config = app.state::<ConfigState>();
        let config = config.config.lock_safe();
        let metronome = app.state::<MetronomeState>();
        let launch_quantize = metronome.launch_quantize();
        let bpm = metronome.bpm.load(Ordering::Relaxed);
        Self {
            note_range_bounds: config.note_range_bounds,
            gate_ms: config.pizzicato_gate_ms,
            time_signature: config.time_signature,
            accent_levels: config.accent_levels,
            launch_quantize,
            beat_ns: wake_period_ns(bpm) * WAKES_PER_BEAT,
        }
    }
}

/// Step rate of a synth, in beats of its own tempo per metronome beat: its
/// tempo ratio, snapped to the exact fraction dividing the quantize period when
/// the quantize is on (see [`quantized_ratio`]). Snapping the rate is what keeps
/// the steps in phase with the master: a synth launched on a boundary (its
/// launch gate resets the accumulator there) stays on every later boundary,
/// without the tick ever forcing a step — which would cut a note longer than the
/// period.
///
/// The single place that decides a synth's step rate, shared by the metronome
/// tick and the manual step, so a note lasts the same time whichever drives it.
/// A non-finite or non-positive ratio (never produced by the UI, which snaps to
/// [`crate::state::TEMPO_RATIOS`]) falls back to 1.
fn step_ratio_for(config: &SynthConfig, signature: TimeSignature) -> f64 {
    let ratio = if config.tempo_ratio.is_finite() && config.tempo_ratio > 0.0 {
        config.tempo_ratio
    } else {
        1.0
    };
    if config.quantize {
        let period = quantize_period_wakes(ratio, signature);
        quantized_ratio(ratio, period)
    } else {
        ratio
    }
}

/// Sequence index of the pixel under the playhead once the grid
/// dimensions changed. Zones are grid coordinates, kept (clipped) as-is
/// across a column-count change, so the playhead stays on the same (x, y)
/// cell when it still exists in the new sequence; otherwise it restarts.
fn cursor_after_resize(old: &CachedSequence, cursor: usize, new: &CachedSequence) -> usize {
    if old.sequence.is_empty() || old.width == 0 {
        return 0;
    }
    let pixel = old.sequence[cursor % old.sequence.len()];
    let (x, y) = (pixel % old.width, pixel / old.width);
    if x >= new.width || y >= new.height {
        return 0;
    }
    let target = y * new.width + x;
    new.sequence.iter().position(|&p| p == target).unwrap_or(0)
}

/// Outcome of one synth step (see `step_synth_once`).
#[derive(Debug, Default, PartialEq)]
struct StepOutcome {
    /// False when the play pattern skipped this step: no pixel was read and
    /// the pixel playhead did not move.
    played: bool,
    /// Duration of the played pixel, in the synth's own beats, when the
    /// note-lengths feature is enabled. `None` otherwise.
    length: Option<f64>,
    /// When the note offset deferred this articulation, the generation that
    /// tags it and its resulting playback state. Used by the manual step to
    /// schedule the sustained Note Off against the notes that will sound,
    /// not the ones still in the live flags.
    deferred: Option<(u32, ArticulationState)>,
}

/// Result of the play-pattern gate for one step.
#[derive(Debug, PartialEq, Eq)]
struct PatternGate {
    /// Pattern index consumed by this step (for the UI's halo).
    step: usize,
    /// Whether the step plays a pixel.
    plays: bool,
    /// Whether the pattern option is enabled (a disabled pattern always
    /// plays and has no halo).
    enabled: bool,
}

/// Consumes one step of the synth's play pattern.
///
/// The pattern index advances on every step, checked or not; the pixel
/// cursor does not move here (only a played step advances it). The gate
/// deliberately leaves the sounding notes alone: a held note (a whole note,
/// for instance) keeps ringing across the rest, as its length requires, and
/// the next played pattern step re-articulates or releases it through the
/// normal articulation path.
fn play_pattern_gate(synth: &mut Synth) -> PatternGate {
    let pattern = &synth.config.play_pattern;
    if !pattern.enabled {
        synth.playback.pattern_step = 0;
        return PatternGate {
            step: 0,
            plays: true,
            enabled: false,
        };
    }
    let count = pattern.step_count();
    let index = synth.playback.pattern_step % count;
    let plays = pattern.plays(index);
    synth.playback.pattern_step = (index + 1) % count;
    PatternGate {
        step: index,
        plays,
        enabled: true,
    }
}

/// Whether the next step of the synth's play pattern plays a pixel (true
/// when the pattern is disabled). A rest must not pull the visual cursor to
/// the next pixel before that pixel actually plays: the cursor is only
/// announced ahead when the next step will play it.
fn next_pattern_step_plays(synth: &Synth) -> bool {
    let pattern = &synth.config.play_pattern;
    if !pattern.enabled {
        return true;
    }
    pattern.plays(synth.playback.pattern_step % pattern.step_count())
}

/// Fields of a `synth-pixel-upcoming` announcement that depend on the synth
/// state: the pixel the next step displays (only when that step plays — a
/// rest leaves the cursor on its pixel) and the play-pattern step it reaches
/// (only when the pattern is enabled; the gate already advanced the index, so
/// it points at the next step). Pure, shared with the tests.
fn upcoming_targets(synth: &Synth, sequence: &[usize]) -> (Option<usize>, Option<usize>) {
    let pattern = &synth.config.play_pattern;
    let pattern_step = pattern
        .enabled
        .then(|| synth.playback.pattern_step % pattern.step_count());
    let cursor = if sequence.is_empty() || !next_pattern_step_plays(synth) {
        None
    } else {
        Some(sequence[synth.playback.cursor % sequence.len()])
    };
    (cursor, pattern_step)
}

/// The playhead after a played step, following the current travel direction:
/// back-and-forth reverses it at the sequence bounds, loop wraps around (in
/// the travel direction), and a one-shot sequence raises `end_pending` so
/// the next tick stops the synth after the final note has rung for a full
/// step. Pure and shared with the tests, so the stepping policy is verified
/// without the metronome thread.
#[derive(Debug, PartialEq, Eq)]
struct PlayheadAdvance {
    next: usize,
    forward: bool,
    end_pending: bool,
}

fn advance_playhead(
    config: &SynthConfig,
    playback: &Playback,
    pos: usize,
    seq_len: usize,
) -> PlayheadAdvance {
    let mut forward = playback.play_forward;
    let at_end = forward && pos + 1 >= seq_len;
    let at_start = !forward && pos == 0;

    let next = if at_end || at_start {
        if config.loop_enabled {
            if at_end {
                0
            } else {
                seq_len - 1
            }
        } else if config.back_and_forth {
            forward = !forward;
            if at_end {
                if seq_len > 1 {
                    pos - 1
                } else {
                    pos
                }
            } else if seq_len > 1 {
                pos + 1
            } else {
                pos
            }
        } else {
            pos // end of a one-shot sequence: end_pending stops on the next tick
        }
    } else if forward {
        pos + 1
    } else {
        pos - 1
    };

    PlayheadAdvance {
        next,
        forward,
        end_pending: (at_end || at_start) && !config.loop_enabled && !config.back_and_forth,
    }
}

/// Advances the per-synth tempo accumulator by one wake, returning the
/// post-step carry when a step fires at this wake (`None` otherwise).
///
/// A step only ever fires once the accumulator holds a full beat of the
/// synth's own tempo: the grid is never forced. Forcing one on a quantize
/// boundary used to cut any note longer than the period in half (a whole note
/// at ratio 1/2 lasts two bars, the period is one), so the note lengths chosen
/// by the pixel's brightness were not honoured. The quantization keeps its
/// other job — the rate snap of [`quantized_ratio`] — which is what keeps the
/// steps in phase with the master over time.
///
/// Pure, so the step pacing and the play pattern's tempo relationship are
/// unit-tested without the metronome thread.
fn wake_fires(accumulator: &mut f64, step_ratio: f64) -> Option<f64> {
    *accumulator += step_ratio / WAKES_PER_BEAT as f64;
    if *accumulator < 1.0 - ACC_EPSILON {
        return None;
    }
    let carry = *accumulator - 1.0;
    *accumulator = carry;
    Some(carry)
}

/// Plays the pixel at the synth's current playhead position, then advances
/// the playhead by one pixel in its zone sequence (MIDI notes + UI payload),
/// exactly like a metronome tick would. Used both by the metronome thread
/// and by the manual step command; the synth does not need to be playing.
///
/// Returns `Some(length_beats)` when note lengths are enabled: the pixel
/// occupies exactly that duration (in beats of the synth's own tempo),
/// which the caller applies to the tempo accumulator. `None` means the
/// historical behavior: quarter-note steps with legato sustain.
///
/// `timing` carries the planned wake timeline of the metronome thread, used
/// to announce the next pixel through `synth-pixel-upcoming`; it is `None`
/// for a manual step (no announcement).
///
/// `out` collects the MIDI messages and the UI events of the step: the caller
/// sends and emits them once the image and synth locks are released.
#[allow(clippy::too_many_arguments)] // flat by design: the step context is threaded explicitly
fn step_synth_once(
    app: &AppHandle,
    synth: &mut Synth,
    image: &DynamicImage,
    midi: &MidiState,
    tick: TickConfig,
    timing: Option<WakeTiming>,
    out: &mut WakeOutput,
) -> StepOutcome {
    let width = image.width() as usize;
    let height = image.height() as usize;

    // Flat sequence of pixels covered by the synth's zones, in the synth's
    // reading direction (sorted or per-zone blocks depending on
    // sorted_reading). The cursor is an index into this sequence; zones
    // partially outside the image are clipped, and an empty zone list
    // (nothing selected) leaves a paused synth stalled.
    //
    // The sequence is cached on the synth and rebuilt only when the grid
    // dimensions change: rebuilding it every tick is O(selection) and
    // dominated large selections. Zone/direction/sorted edits invalidate
    // the cache explicitly (Synth::invalidate_sequence).
    if synth
        .playback
        .cached_sequence
        .as_ref()
        .is_none_or(|c| c.width != width || c.height != height)
    {
        let sequence = build_pixel_sequence(
            &synth.zones,
            width,
            height,
            synth.config.reading_direction,
            synth.config.sorted_reading,
        );
        let rebuilt = CachedSequence {
            width,
            height,
            sequence,
        };
        // A grid resize (not an explicit invalidation, which remaps the
        // cursor itself): keep the playhead on the same cell
        if let Some(old) = synth.playback.cached_sequence.as_ref() {
            synth.playback.cursor = cursor_after_resize(old, synth.playback.cursor, &rebuilt);
        }
        synth.playback.cached_sequence = Some(rebuilt);
    }
    let seq_len = synth
        .playback
        .cached_sequence
        .as_ref()
        .map_or(0, |cached| cached.sequence.len());

    // Deferred end of a non-looping sequence: end_pending means the last
    // pixel was played on the previous tick and its note has now rung for
    // a full step period — stop the synth. A playing synth whose zones
    // were emptied (or fully clipped away) mid-playback stops the same
    // way: without this the tick would silently stall, leaving the
    // sounding note on forever and the UI in its playing state.
    if seq_len == 0 || (synth.playback.end_pending && !synth.config.loop_enabled) {
        if synth.playback.playing {
            // Stop, release the sounding notes (cancelling any pending
            // gate) and rewind for the next start
            synth.stop_playback(midi);
            synth.playback.cursor = 0;
            synth.playback.play_forward = true;
            out.stopped(synth.id);
        }
        return StepOutcome::default();
    }

    // Play pattern: a step may be a rest (unchecked). The pattern index
    // advances on every step, but the pixel playhead only moves when a
    // pixel is actually played. No MIDI message, no tick and no note
    // release: a held note keeps ringing across the rest.
    let gate = play_pattern_gate(synth);
    if !gate.plays {
        // The halo follows every step, rests included.
        if gate.enabled {
            out.events.push(WakeEvent::PatternStep(PlayPatternStep {
                id: synth.id,
                step: gate.step,
            }));
        }
        // A rest still occupies one pattern step: with the pattern on it lasts
        // the pattern's single length, like every played step (the historical
        // fixed one-beat step otherwise). The announced step must use it too,
        // or the visual lead would drift against the sound across a rest.
        let step_length = pattern_step_length(&synth.config);
        // Keep the visual lead alive across rests: the next step is announced
        // (its play-pattern halo moves ahead of the sound), while the cursor
        // only moves when that step plays a pixel.
        announce_next_pixel(synth, step_length, timing, width, height, out);
        return StepOutcome {
            length: step_length,
            ..StepOutcome::default()
        };
    }

    let sequence = &synth
        .playback
        .cached_sequence
        .as_ref()
        .expect("just built")
        .sequence;
    let pos = synth.playback.cursor % seq_len;

    // Read the pixel at the current playhead position (the payload reports
    // the absolute pixel index, not the sequence index)
    let pixel_index = sequence[pos];
    let px = pixel_index as u32;
    let x = px % width as u32;
    let y = px / width as u32;
    let pixel = image.get_pixel(x, y);
    let (r, g, b, a) = (pixel[0], pixel[1], pixel[2], pixel[3]);
    // Manually silenced pixel (rest): the playhead still travels over it,
    // it just sounds nothing — like a fully transparent one (see `is_silent`)
    let manual_mute = pixel_in_zones(&synth.mute_zones, x, y);
    let muted = is_silent(manual_mute, a, &synth.config);
    let luma = pixel_luma(r, g, b);
    let brightness_level = luma_to_level(luma);
    // Measure accent: the pixel's velocity is scaled by the accent level of
    // the step it starts on. The slot is the synth's own played-step counter,
    // so it follows its tempo ratio, its note lengths, its rests, its play
    // pattern and its sequence loop, and can never repeat on two consecutive
    // steps (the master wake grid used to re-read the same beat's accent for
    // every step falling inside it — a triplet length or a fast ratio then
    // doubled the downbeat). Disabled or past the bar's slots, the factor is
    // neutral (100%) and the pixel keeps its saturation-derived velocity.
    let accent = accent_percent(
        tick.time_signature,
        tick.accent_levels,
        &synth.config.accent_pattern,
        synth.config.accent_enabled,
        step_accent_slot(&synth.playback, tick.time_signature.numerator()),
    );
    let velocity = pixel_velocity(r, g, b, a, &synth.config, accent);
    synth.playback.velocity = velocity;

    // Note lengths: the pixel's brightness picks a duration among the enabled
    // lengths and each pixel is played as a distinct note of that fixed
    // duration (no legato). Empty list = all quarter notes, i.e. the
    // historical legato behavior. While the play pattern drives the reading,
    // every step — rests included, see above — takes the pattern's single
    // length instead and the brightness no longer picks anything. The
    // duration applies even to muted pixels, so the rhythm structure stays
    // consistent.
    let note_length = step_note_length(&synth.config, brightness_level);

    // User-configurable note-range bounds (bass, medium, treble) and the
    // pizzicato minimum gate, both from the global configuration snapshot.
    let TickConfig {
        note_range_bounds,
        gate_ms,
        ..
    } = tick;

    // Pizzicato with a minimum gate keeps `note_is_on` set until the
    // scheduled Note Off, so it must force a re-articulation on every pixel:
    // otherwise a run of identical pixels would hold one note instead of
    // plucking each. With note lengths enabled the retrigger is already on,
    // unless the legato tie is on (identical notes are then held) — and the
    // tie is ignored while the play pattern drives the reading, where every
    // step has the same duration.
    let retrigger = articulation_retrigger(
        note_length.is_some(),
        synth.config.note_sustain,
        legato_tie(&synth.config),
        gate_ms,
    );

    // The grid dimensions travel with the cursor so the frontend and the
    // projection mirror decode the absolute pixel index against the grid
    // it was computed on — they stay in sync even when the column count
    // changes while synths are playing
    let mut payload = PixelTick {
        id: synth.id,
        cursor: pixel_index,
        w: width,
        h: height,
        r,
        g,
        b,
        a,
        brightness_level,
        velocity,
        mode: synth.config.mode,
        note: None,
        raw_note: None,
        hue: None,
        voices: None,
        muted: false,
        pattern_step: gate.enabled.then_some(gate.step),
    };

    let plan = match synth.config.mode {
        SynthMode::Monophonic => plan_monophonic(
            synth,
            &note_range_bounds,
            r,
            g,
            b,
            velocity,
            &mut payload,
            retrigger,
            muted,
        ),
        SynthMode::Polyphonic => plan_polyphonic(
            synth,
            &note_range_bounds,
            r,
            g,
            b,
            velocity,
            &mut payload,
            retrigger,
            muted,
        ),
    };

    // Note offset: delay the whole articulation (the previous Note Offs and
    // the new Note Ons) by a share of the synth's own step — the interval this
    // pixel actually occupies, so the delay always expires before the next
    // step is planned (see `note_offset_delay`). A step that plays no note
    // (chance, manual silence) is never delayed, and a zero offset takes the
    // historical immediate path — strictly unchanged.
    let step_ratio = timing.map_or(synth.config.tempo_ratio, |t| t.step_ratio);
    let step_beats = note_length.unwrap_or(1.0);
    let offset = note_offset_delay(
        synth.config.note_offset,
        tick.beat_ns,
        step_ratio,
        step_beats,
    );
    let deferred = !offset.is_zero() && plan.has_note_ons();
    let mut deferred_state = None;

    if deferred {
        // The generation is bumped now: a later articulation (or a release)
        // bumps it again and cancels this pending batch.
        synth.playback.note_generation = synth.playback.note_generation.wrapping_add(1);
        let generation = synth.playback.note_generation;
        let port = synth.config.midi_port;
        let channel = synth.config.channel;
        let sustain = synth.config.note_sustain;
        let skip_if_playing = timing.is_none();
        let mut messages = plan.messages;
        let mut state = plan.state;

        // Pizzicato: the release belongs to this delayed articulation. With
        // a zero gate it rides in the same batch (after the Note Ons); with
        // a minimum gate it is scheduled at `offset + gate`, against the
        // notes this articulation will leave sounding.
        if !sustain {
            if gate_ms == 0 {
                let (mono, poly) = state.gate_notes();
                for note in mono.into_iter().chain(poly) {
                    messages.push(NoteMessage::Off { note });
                }
                state.release();
            } else {
                schedule_state_note_offs(
                    app,
                    synth.uid,
                    generation,
                    port,
                    channel,
                    &state,
                    offset + Duration::from_millis(gate_ms as u64),
                    skip_if_playing,
                );
            }
        }

        deferred_state = Some((generation, state.clone()));
        app.state::<GateState>()
            .schedule_articulation(GateArticulation {
                synth_uid: synth.uid,
                generation,
                port,
                channel,
                messages,
                state,
                deadline: Instant::now() + offset,
                skip_if_playing,
            });
    } else {
        apply_plan(synth, plan, out);

        // Pizzicato: with the sustain disabled, release the notes right after
        // their articulation. Without a minimum gate the Note Off is sent
        // immediately (historical behavior): the instrument's natural decay
        // shapes the tail, and clearing note_is_on makes every following pixel
        // re-articulate. With a minimum gate the Note Off is deferred by
        // `pizzicato_gate_ms` through the scheduler, so a software synth whose
        // envelope needs time to rise produces a real pluck; the note_is_on
        // flags stay set and the forced retrigger above turns the previous note
        // off (bumping the generation, cancelling the stale gate). The playback
        // rhythm is unchanged: note lengths still pace the pixels.
        if !synth.config.note_sustain {
            if gate_ms == 0 {
                let (port, channel) = (synth.config.midi_port, synth.config.channel);
                synth.release_notes_with(|note| out.push_off(port, channel, note));
            } else {
                schedule_note_offs(app, synth, Duration::from_millis(gate_ms as u64), false);
            }
        }
    }

    out.events.push(WakeEvent::Tick(payload));

    // Then advance the playhead for the next step, following the current
    // travel direction (see `advance_playhead`), and the accent measure with
    // it: the slot counts the played steps, so it must move exactly here and
    // nowhere else (the sequence loop does not reset it).
    let advance = advance_playhead(&synth.config, &synth.playback, pos, seq_len);
    synth.playback.play_forward = advance.forward;
    synth.playback.cursor = advance.next;
    synth.playback.end_pending = advance.end_pending;
    synth.playback.accent_slot =
        next_accent_slot(synth.playback.accent_slot, tick.time_signature.numerator());

    // Announce the next step (a prediction) so the frontend can draw its
    // cursor and the play-pattern halo slightly ahead of the sound. Purely
    // additive: the MIDI path and the `synth-pixel-tick` above are untouched,
    // and the authoritative tick still corrects the display if the sequence
    // changed in the meantime. Nothing is announced at the end of a one-shot
    // sequence or when there is no planned instant (manual step).
    announce_next_pixel(synth, note_length, timing, width, height, out);

    StepOutcome {
        played: true,
        length: note_length,
        deferred: deferred_state,
    }
}

/// Musical cycle of a per-synth tempo ratio, in master beats: the smallest
/// `q` (1-8) such that `ratio * q` is a whole number of steps, i.e. after `q`
/// master beats the synth's steps realign on the beat. The UI ratios are
/// simple fractions (1/2, 2/3, 3/4, 1, 4/3, 3/2, 2) whose stored decimals
/// (0.66, 1.33) are approximations, hence the tolerance. Falls back to 1 when
/// no small cycle fits (arbitrary hand-edited ratio).
fn ratio_cycle_beats(ratio: f64) -> u64 {
    for q in 1..=8u64 {
        let steps = ratio * q as f64;
        if (steps - steps.round()).abs() < 0.03 {
            return q;
        }
    }
    1
}

/// Effective master-tempo quantize period, in wakes: the bar length rounded
/// up to the next multiple of the ratio's cycle, so the period holds a whole
/// number of the synth's steps and a boundary is always a natural step point
/// for a synth launched on one. Working in wakes keeps it exact for every
/// signature: the bar
/// is `numerator × wakes_per_unit`, which is not a whole number of beats in
/// x/8 (7/8 is 3.5 beats), while the wake grid represents it exactly.
fn quantize_period_wakes(ratio: f64, signature: TimeSignature) -> u64 {
    let cycle_wakes = ratio_cycle_beats(ratio) * WAKES_PER_BEAT;
    let bar = bar_wakes(signature).max(1);
    bar.div_ceil(cycle_wakes) * cycle_wakes
}

/// Step rate used while the quantize is on: the stored ratio snapped to the
/// exact fraction that divides the period into a whole number of steps
/// (`n / period`). Feeding this to the accumulator spaces the period's steps
/// evenly, so a synth launched on a boundary keeps landing on every later one
/// without any step being forced (which would cut a note longer than the
/// period). For the approximate UI decimals (0.66, 1.33) this is a sub-wake
/// speed-up (`2/3`, `4/3`); for exact ratios it is the ratio itself.
fn quantized_ratio(ratio: f64, period_wakes: u64) -> f64 {
    let steps = (ratio * period_wakes as f64 / WAKES_PER_BEAT as f64)
        .round()
        .max(1.0);
    steps * WAKES_PER_BEAT as f64 / period_wakes as f64
}

thread_local! {
    /// xorshift64* state of the chance draw, per thread and seeded lazily
    /// from the wall clock on first use.
    static CHANCE_RNG: Cell<u64> = const { Cell::new(0) };
}

/// Next pseudo-random `u64` (xorshift64*), seeding the thread-local state
/// from the clock the first time. Only the chance draw uses it; quality
/// beyond "unpredictable enough to hear as random" is irrelevant.
fn next_rand() -> u64 {
    CHANCE_RNG.with(|cell| {
        let mut x = cell.get();
        if x == 0 {
            x = now_ns() | 1; // never zero: a zero state is a fixed point
        }
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        cell.set(x);
        x.wrapping_mul(0x2545F4914F6CDD1D)
    })
}

/// Whether a step is silenced by the chance, given a fresh roll (0-99) and
/// the play probability (1-100): the step plays when the roll is below the
/// probability. 100 always plays, 1 plays roughly one step in a hundred.
fn chance_silences_at(roll: u8, probability: u8) -> bool {
    roll >= probability.min(100)
}

/// Whether this step is silenced by the chance: only with `chance` on, and
/// on a fresh draw each call — so a looping sequence is re-rolled on every
/// pass over the same pixel (see `step_synth_once`).
fn chance_silences(config: &SynthConfig) -> bool {
    config.chance && chance_silences_at((next_rand() % 100) as u8, config.chance_probability)
}

/// Duration of a note length, in beats of the synth's own tempo. When
/// `ternary` is set the length is played as a triplet (3 in the time of
/// 2), i.e. its nominal value is multiplied by 2/3.
fn length_beats(length: NoteLength, ternary: bool) -> f64 {
    let base = match length {
        NoteLength::Whole => 4.0,
        NoteLength::Half => 2.0,
        NoteLength::Quarter => 1.0,
        NoteLength::Eighth => 0.5,
        NoteLength::Sixteenth => 0.25,
    };
    if ternary {
        base * 2.0 / 3.0
    } else {
        base
    }
}

/// Duration of every step of the play pattern, in the synth's own beats:
/// `Some` while the pattern drives the reading (its single step length, the
/// ternary factor included), `None` otherwise. Rests take it too: a pattern
/// step always lasts the same time, played or not.
fn pattern_step_length(config: &SynthConfig) -> Option<f64> {
    config.play_pattern.enabled.then(|| {
        length_beats(
            config.pattern_length_or_shortest(),
            config.note_length_ternary,
        )
    })
}

/// Duration of a played pixel: the pattern's single step length while the play
/// pattern drives the reading (the brightness then picks no duration, so the
/// reversed mapping has nothing to map), otherwise the brightness-chosen
/// length among the enabled ones. `None` = the historical fixed one-beat step
/// (no note lengths enabled).
fn step_note_length(config: &SynthConfig, brightness_level: u8) -> Option<f64> {
    if let Some(step) = pattern_step_length(config) {
        return Some(step);
    }
    (!config.note_lengths.is_empty()).then(|| pick_note_length(config, brightness_level))
}

/// Whether the legato tie applies: identical consecutive steps are held as one
/// note only outside the play pattern. Every pattern step has the same
/// duration, so the tie has nothing to distinguish there; the stored value is
/// kept and comes back when the pattern goes off.
fn legato_tie(config: &SynthConfig) -> bool {
    config.note_legato && !config.play_pattern.enabled
}

/// Maps the pixel's brightness level (0–127) to a duration among the
/// enabled note lengths: the level range is split into as many equal
/// bands as enabled lengths. By default the darkest band gets the
/// shortest length and the brightest the longest; `note_length_reversed`
/// flips the direction.
///
/// The highlight visualization calls this very function (`highlight.rs`), so
/// the duration it shows is exactly the one the pixel will be played with.
pub(crate) fn pick_note_length(config: &SynthConfig, brightness_level: u8) -> f64 {
    length_beats(
        pick_note_length_kind(config, brightness_level),
        config.note_length_ternary,
    )
}

/// The enabled note length `pick_note_length` selects for a brightness level.
/// Split out so the rhythm highlight can name the chosen duration (its grey
/// level is the *base* length, before the ternary factor), while playback
/// keeps working on the beats it turns into.
pub(crate) fn pick_note_length_kind(config: &SynthConfig, brightness_level: u8) -> NoteLength {
    // At most five lengths are offered (`NoteLength` has five variants and
    // the list is deduplicated): a stack array keeps this allocation free,
    // and it runs once per played pixel.
    let mut lengths = [(NoteLength::Quarter, 0.0f64); 5];
    let mut n = 0;
    for &length in &config.note_lengths {
        if n == lengths.len() {
            break;
        }
        lengths[n] = (length, length_beats(length, config.note_length_ternary));
        n += 1;
    }
    if n == 0 {
        return NoteLength::Quarter; // defensive: sanitized lists are never empty
    }
    let lengths = &mut lengths[..n];
    if config.note_length_reversed {
        lengths.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    } else {
        lengths.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
    }
    let idx = (brightness_level as usize * n / 128).min(n - 1);
    lengths[idx].0
}

/// Wakes per beat unit of a signature (the denominator note): a quarter
/// note is 12 wakes, an eighth 6. Every offered signature divides evenly
/// (see `TimeSignature`).
fn wakes_per_unit(signature: TimeSignature) -> u64 {
    WAKES_PER_BEAT * 4 / signature.denominator() as u64
}

/// Length of one bar of the signature, in wakes.
fn bar_wakes(signature: TimeSignature) -> u64 {
    signature.numerator() as u64 * wakes_per_unit(signature)
}

/// The accent slot reached by the next played step: the synth's own
/// played-step counter, reduced modulo the accent cycle. Being the synth's own
/// counter (and not the master wake grid), the accent follows its steps —
/// tempo ratio, note lengths, rests, the play pattern and the sequence loop
/// alike — and can never repeat on two consecutive steps. A signature change
/// mid-playback is absorbed by the reduction, never a panic.
fn next_accent_slot(slot: usize, numerator: usize) -> usize {
    (slot + 1) % numerator.max(1)
}

/// Accent slot of the step about to be played, reduced modulo the current
/// signature's numerator: the synth's own counter, so the accent no longer
/// depends on where the master clock stands. Reduced again on read (the
/// counter was advanced against the previous numerator), which keeps a
/// signature change mid-playback safe.
fn step_accent_slot(playback: &Playback, numerator: usize) -> usize {
    playback.accent_slot % numerator.max(1)
}

/// Position of a wake in the measure, for the current signature: its
/// 0-based beat slot (`beat_in_bar`, the beat unit being the signature's
/// denominator note) and whether the wake sits exactly on a beat boundary.
/// The measure is walked from the metronome's absolute origin, so every synth
/// shares it (the launch quantization and the metronome itself read it; the
/// accent cycle is the synth's own). Pure, so the beat math is
/// unit-tested without the metronome thread.
fn beat_position(signature: TimeSignature, wake: u64) -> (u64, bool) {
    let unit = wakes_per_unit(signature).max(1);
    let beat = wake / unit;
    (
        beat % signature.numerator() as u64,
        wake.is_multiple_of(unit),
    )
}

/// Whether a synth waiting for its launch may go at a wake sitting at
/// `beat_in_bar` (0 = downbeat), `is_beat_boundary` telling whether the wake
/// is exactly on a beat. `Off` never waits, `Beat` launches on any beat
/// boundary and `Bar` only on the downbeat. Pure, so the timing policy is
/// unit-tested without the metronome thread.
fn should_launch(mode: LaunchQuantize, beat_in_bar: u64, is_beat_boundary: bool) -> bool {
    match mode {
        LaunchQuantize::Off => true,
        LaunchQuantize::Beat => is_beat_boundary,
        LaunchQuantize::Bar => is_beat_boundary && beat_in_bar == 0,
    }
}

/// Velocity multiplier (percent) of the accent sitting at `slot` in the
/// synth's pattern: 100 (neutral) when the accent is off or when the slot
/// falls past the signature's numerator.
fn accent_percent(
    signature: TimeSignature,
    levels: AccentLevels,
    pattern: &[AccentLevel; 16],
    enabled: bool,
    slot: usize,
) -> u8 {
    if !enabled {
        return 100;
    }
    if slot >= signature.numerator() {
        return 100;
    }
    levels.percent(pattern[slot])
}

/// Applies an accent multiplier (percent) to a velocity, clamped to 1–127:
/// an accent never silences a note (rests stay the silence pattern's job).
fn apply_accent(velocity: u8, percent: u8) -> u8 {
    ((velocity as u32 * percent as u32) / 100).clamp(1, 127) as u8
}

/// The union of the enabled note-range sub-ranges, sorted and merged so their
/// pitches are walked exactly once in ascending order. At most three entries
/// (there are three sub-ranges), so the whole thing lives on the stack: the
/// note mapping runs once per pixel and per voice on the metronome thread, and
/// must not touch the allocator there. An empty union means no sub-range is
/// enabled (the full 0–127 range is used).
#[derive(Clone, Copy, Default)]
pub(crate) struct NoteRanges {
    ranges: [(u8, u8); 3],
    len: usize,
}

impl NoteRanges {
    pub(crate) fn new(bounds: &[(u8, u8); 3], toggles: &[bool; 3]) -> Self {
        // Insertion sort of the enabled sub-ranges (three items at most)
        let mut sorted = [(0u8, 0u8); 3];
        let mut sorted_len = 0;
        for (i, &on) in toggles.iter().enumerate() {
            if !on {
                continue;
            }
            let range = bounds[i];
            let mut at = sorted_len;
            while at > 0 && sorted[at - 1] > range {
                sorted[at] = sorted[at - 1];
                at -= 1;
            }
            sorted[at] = range;
            sorted_len += 1;
        }

        // Merge the overlapping or adjacent ones
        let mut merged = Self::default();
        for &(lo, hi) in &sorted[..sorted_len] {
            if merged.len > 0 {
                let last = &mut merged.ranges[merged.len - 1];
                if lo as i32 <= last.1 as i32 + 1 {
                    if hi > last.1 {
                        last.1 = hi;
                    }
                    continue;
                }
            }
            merged.ranges[merged.len] = (lo, hi);
            merged.len += 1;
        }
        merged
    }

    /// No sub-range enabled: every pitch is allowed.
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The merged ranges, ascending (empty = the full 0–127 range).
    fn get(&self) -> &[(u8, u8)] {
        &self.ranges[..self.len]
    }
}

/// Rescales a normalized value (0.0–1.0) proportionally across the enabled
/// note-range sub-ranges: the pitch rises gradually and continuously from
/// the low bound of the first enabled sub-range to the high bound of the
/// last one as the value increases. With several disjoint sub-ranges
/// enabled, the sweep walks through each of them in order, skipping the
/// gaps. With no sub-range enabled, the full MIDI range (0–127) is used.
fn rescale_into_range(normalized: f32, ranges: &NoteRanges) -> u8 {
    if ranges.is_empty() {
        return (normalized.clamp(0.0, 1.0) * 127.0).round() as u8;
    }

    // Index of the note within the concatenated playable notes (inclusive bounds)
    let total: i32 = ranges
        .get()
        .iter()
        .map(|&(lo, hi)| hi as i32 - lo as i32 + 1)
        .sum();
    let mut index = (normalized.clamp(0.0, 1.0) * (total - 1) as f32).round() as i32;
    for &(lo, hi) in ranges.get() {
        let span = hi as i32 - lo as i32 + 1;
        if index < span {
            return (lo as i32 + index) as u8;
        }
        index -= span;
    }
    ranges.get().last().map_or(0, |&(_, hi)| hi)
}

/// Snaps a note to the nearest pitch allowed by the ranges and the scale (the
/// nearest degree within the enabled ranges). Ties go to the lower pitch; a
/// note already allowed is returned unchanged, and a note with no allowed
/// pitch at all is returned as-is (a range too narrow for the scale falls back
/// to the unquantized pitch rather than going silent).
///
/// Allocation free: it scans outwards from the note inside each range (a scale
/// has at least one degree, so 12 semitones always reach one) instead of
/// materializing the allowed set.
fn snap_to_scale(config: &SynthConfig, note: u8, ranges: &NoteRanges) -> u8 {
    /// Semitones to scan on each side: a scale holds at least one degree, so
    /// twelve consecutive semitones always reach one.
    const OCTAVE: usize = 12;
    let root = config.scale_root as i16;
    let intervals = &config.scale.notes;
    let allowed = |n: i16| intervals.contains(&((n - root).rem_euclid(12) as u8));

    // A single full range when no sub-range is enabled (the linear mapping).
    const FULL: [(u8, u8); 1] = [(0, 127)];
    let scan: &[(u8, u8)] = if ranges.is_empty() {
        &FULL
    } else {
        ranges.get()
    };

    let mut below: Option<u8> = None;
    let mut above: Option<u8> = None;
    for &(lo, hi) in scan {
        let (lo, hi) = (lo as i16, hi as i16);
        // Nearest allowed pitch at or below the note, in this range
        for n in (lo..=note.min(hi as u8) as i16).rev().take(OCTAVE) {
            if allowed(n) {
                if below.is_none_or(|b| n > b as i16) {
                    below = Some(n as u8);
                }
                break;
            }
        }
        // Nearest allowed pitch at or above the note, in this range
        for n in (note.max(lo as u8) as i16..=hi).take(OCTAVE) {
            if allowed(n) {
                if above.is_none_or(|a| n < a as i16) {
                    above = Some(n as u8);
                }
                break;
            }
        }
    }

    match (below, above) {
        (Some(lo), Some(hi)) => {
            if note - lo <= hi - note {
                lo
            } else {
                hi
            }
        }
        (Some(lo), None) => lo,
        (None, Some(hi)) => hi,
        (None, None) => note,
    }
}

/// Full pixel-to-pitch translation for one voice: rescales the normalized
/// hue/channel value across the enabled note-range sub-ranges, then
/// quantizes the result to the synth's scale (no-op when the scale holds
/// all twelve semitones — the historical behavior, every semitone allowed).
/// Also the vocal point of the "note" highlight (`highlight.rs`), which must
/// show the note the engine will play for a pixel.
pub(crate) fn effective_note_for(
    config: &SynthConfig,
    normalized: f32,
    bounds: &[(u8, u8); 3],
    toggles: &[bool; 3],
) -> u8 {
    let ranges = NoteRanges::new(bounds, toggles);
    let note = rescale_into_range(normalized, &ranges);
    if config.scale.is_chromatic() {
        note
    } else {
        snap_to_scale(config, note, &ranges)
    }
}

/// One equal-sized hue sector of the monophonic sector mapping: the pitch
/// class it plays and its angular bounds in shifted hue degrees
/// (`start <= hue < end`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HueSector {
    pub pitch_class: u8,
    pub start: f64,
    pub end: f64,
}

/// The hue circle split into one equal sector per scale degree, on the stack:
/// the sector mapping runs once per pixel on the metronome thread. Sector 0
/// starts on the tonic, then the degrees follow in ascending order
/// (`scale.notes + root`, modulo 12). A sanitized scale never holds more than
/// twelve notes; a defensively truncated one simply spans fewer sectors.
#[derive(Clone, Copy)]
pub(crate) struct HueSectors {
    items: [HueSector; 12],
    len: usize,
}

impl HueSectors {
    pub(crate) fn new(scale: &Scale, root: u8) -> Self {
        let filled = HueSector {
            pitch_class: 0,
            start: 0.0,
            end: 0.0,
        };
        let mut items = [filled; 12];
        let count = scale.notes.len().min(items.len());
        if count > 0 {
            let width = 360.0 / count as f64;
            for (i, &offset) in scale.notes.iter().take(count).enumerate() {
                items[i] = HueSector {
                    pitch_class: ((root as u16 + offset as u16) % 12) as u8,
                    start: i as f64 * width,
                    end: (i as f64 + 1.0) * width,
                };
            }
        }
        Self { items, len: count }
    }

    pub(crate) fn as_slice(&self) -> &[HueSector] {
        &self.items[..self.len]
    }
}
/// Locates a shifted hue on the sector ruler: returns the sector index and
/// the relative position `p` in `[0, 1[` inside it. 360° folds back to 0°.
fn sector_position(hue: f64, sectors: &[HueSector]) -> Option<(usize, f64)> {
    if sectors.is_empty() {
        return None;
    }
    let hue = hue.rem_euclid(360.0);
    let index = sectors
        .iter()
        .position(|sector| hue < sector.end)
        .unwrap_or(sectors.len() - 1);
    let sector = sectors[index];
    let span = sector.end - sector.start;
    let p = if span > 0.0 {
        ((hue - sector.start) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some((index, p))
}

/// Highest number of times one pitch class occurs in the MIDI range (every
/// twelfth note from 0 to 127): the sector mapping keeps them in a stack array.
pub(crate) const MAX_CLASS_PITCHES: usize = 11;

/// Every MIDI pitch of one class within the merged enabled ranges, ascending,
/// written into a stack buffer (see [`MAX_CLASS_PITCHES`]).
/// No filter enabled = full 0–127, like the linear mapping.
pub(crate) fn pitches_of_class(pc: u8, ranges: &NoteRanges) -> ([u8; MAX_CLASS_PITCHES], usize) {
    let mut out = [0u8; MAX_CLASS_PITCHES];
    let mut len = 0;
    const FULL: [(u8, u8); 1] = [(0, 127)];
    let scan: &[(u8, u8)] = if ranges.is_empty() {
        &FULL
    } else {
        ranges.get()
    };
    for &(lo, hi) in scan {
        // First note of the class at or above `lo`, then every twelfth
        let offset = (pc as i32 - lo as i32).rem_euclid(12);
        let mut note = lo as i32 + offset;
        while note <= hi as i32 && len < out.len() {
            out[len] = note as u8;
            len += 1;
            note += 12;
        }
    }
    (out, len)
}

/// Sector mapping of a shifted hue: the sector picks the scale degree, then
/// the position inside the sector picks one of its octaves within the range.
/// K = 0 (the pitch class has no occurrence in range) falls back to the
/// linear mapping for the same hue, i.e. the nearest allowed pitch.
fn sector_note_for(
    config: &SynthConfig,
    shifted_hue: f32,
    bounds: &[(u8, u8); 3],
    toggles: &[bool; 3],
    descending: bool,
) -> u8 {
    let sectors = HueSectors::new(&config.scale, config.scale_root);
    let Some((index, p)) = sector_position(shifted_hue as f64, sectors.as_slice()) else {
        return effective_note_for(config, shifted_hue / 360.0, bounds, toggles);
    };
    let ranges = NoteRanges::new(bounds, toggles);
    let (pitches, k) = pitches_of_class(sectors.as_slice()[index].pitch_class, &ranges);
    if k == 0 {
        return effective_note_for(config, shifted_hue / 360.0, bounds, toggles);
    }
    let rank = ((p * k as f64).floor() as usize).min(k - 1);
    if descending {
        pitches[k - 1 - rank]
    } else {
        pitches[rank]
    }
}

/// Shifted hue of a pixel, in degrees: `hue` moved by the synth's hue shift.
/// An achromatic pixel has no hue, and a mapping needs one: it is placed in the
/// middle of the circle, i.e. in the middle of the tessitura, so a grayscale
/// image plays a mid-range note instead of repeating the lowest one.
pub(crate) fn shifted_hue_degrees(config: &SynthConfig, hue: Option<f32>) -> f32 {
    let hue = hue.unwrap_or(ACHROMATIC_HUE);
    (hue + config.hue_shift as f32) % 360.0
}

/// Hue given to a pixel that has none (see [`shifted_hue_degrees`]).
const ACHROMATIC_HUE: f32 = 180.0;

/// Monophonic pitch of a raw pixel hue: applies the hue shift, then the
/// configured mapping (linear by default). Also the monophonic half of the
/// "note" highlight (`highlight.rs`), which must show what the engine plays.
pub(crate) fn mono_note_for(
    config: &SynthConfig,
    hue: Option<f32>,
    bounds: &[(u8, u8); 3],
    toggles: &[bool; 3],
) -> u8 {
    let shifted_hue = shifted_hue_degrees(config, hue);
    match config.note_mapping {
        NoteMapping::Linear => effective_note_for(config, shifted_hue / 360.0, bounds, toggles),
        NoteMapping::SectorsAscending => {
            sector_note_for(config, shifted_hue, bounds, toggles, false)
        }
        NoteMapping::SectorsDescending => {
            sector_note_for(config, shifted_hue, bounds, toggles, true)
        }
    }
}

/// Source of the metronome's timing: the internal tempo, or a MIDI
/// clock. Persisted in the config file (snake_case), applied at startup
/// and on every hot reload of that file.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClockMode {
    /// Follow any incoming MIDI clock, engaging opportunistically (the
    /// historical behavior).
    Auto,
    /// Internal tempo only: incoming clock messages are ignored.
    Off,
    /// Broadcast a MIDI clock (24 ppqn) to every output port while the
    /// metronome runs, with Start/Stop transport messages on play/stop.
    Master,
    /// Follow the MIDI clock of one chosen input port only.
    Input,
}

impl ClockMode {
    /// Compact encoding for the atomic the metronome thread reads on
    /// every wake (atomics avoid lock contention with the timing loop).
    fn encode(self) -> u8 {
        match self {
            ClockMode::Auto => 0,
            ClockMode::Off => 1,
            ClockMode::Master => 2,
            ClockMode::Input => 3,
        }
    }

    fn decode(value: u8) -> Self {
        match value {
            1 => ClockMode::Off,
            2 => ClockMode::Master,
            3 => ClockMode::Input,
            _ => ClockMode::Auto,
        }
    }
}

/// DAW clock sync state: a MIDI clock (24 pulses per quarter note) streamed
/// by a DAW or any external device drives the metronome's tempo while the
/// pulses keep arriving. All fields are atomics so the MIDI input callbacks
/// (which produce the pulses) and the metronome thread (which consumes
/// them) never contend on a lock.
#[derive(Clone, Default)]
pub struct ClockState {
    /// Total number of clock pulses seen since launch (monotonic).
    pub pulses: Arc<AtomicU64>,
    /// Pulse count at the last boundary: the metronome wakes every
    /// PULSES_PER_WAKE pulses past the anchor (24 ppqn → one wake).
    /// Re-anchored by a Start/Continue message so the grid aligns with the
    /// sender's beats.
    pub anchor: Arc<AtomicU64>,
    /// Wall-clock time (ns since the Unix epoch) of the last pulse, to
    /// detect a streaming clock and a stopped one.
    pub last_pulse_ns: Arc<AtomicU64>,
    /// Smoothed pulse period (ns), an exponential moving average of the
    /// observed intervals — the tempo is derived from it.
    pub period_ns: Arc<AtomicU64>,
    /// Set by a Start/Continue message: the metronome thread adopts
    /// `start_wake` as its wake counter (the anchor is already set by the
    /// input handler so the next wake fires on the sender's next pulse).
    pub started: Arc<AtomicBool>,
    /// Wake counter (position within the beat, 0..12) of the first wake
    /// after a Start (0) or a Continue (the Song Position Pointer's).
    pub start_wake: Arc<AtomicU64>,
    /// The sender's beat phase, learned from its last Start/Continue:
    /// `phase + 1`, 0 = unknown. The pulse that makes the counter reach `n`
    /// sits at position `(n - phase) mod 24` within the sender's beat.
    pub beat_phase: Arc<AtomicU64>,
    /// Last Song Position Pointer received (in MIDI beats = sixteenth
    /// notes), `+ 1`, 0 = none pending. Consumed by the next Continue.
    pub song_position: Arc<AtomicU64>,
    /// Set by a MIDI Stop message (0xFC): the metronome thread falls back
    /// to its internal tempo immediately instead of waiting for the pulse
    /// timeout. Cleared by a pulse or a Start/Continue message.
    pub stopped: Arc<AtomicBool>,
}

/// MIDI clock pulses per beat (24 ppqn).
const PULSES_PER_BEAT: u64 = 24;

/// MIDI clock pulses per Song Position Pointer unit (a sixteenth note).
const PULSES_PER_SPP_UNIT: u64 = 6;

impl ClockState {
    /// The sender's beat phase (see `beat_phase`), if a transport message
    /// taught it.
    fn beat_origin(&self) -> Option<u64> {
        self.beat_phase.load(Ordering::Acquire).checked_sub(1)
    }

    /// Re-anchors the grid on a transport message: the next pulse is at
    /// `position` (0..24, a multiple of PULSES_PER_WAKE) within the
    /// sender's beat. The next wake fires on that pulse.
    fn anchor_transport(&self, position: u64) {
        let pulses = self.pulses.load(Ordering::Acquire);
        let position = position % PULSES_PER_BEAT;
        self.anchor
            .store(pulses.wrapping_sub(PULSES_PER_WAKE - 1), Ordering::Release);
        self.start_wake
            .store(position / PULSES_PER_WAKE, Ordering::Release);
        let phase = (pulses % PULSES_PER_BEAT + 1 + PULSES_PER_BEAT - position) % PULSES_PER_BEAT;
        self.beat_phase.store(phase + 1, Ordering::Release);
        self.started.store(true, Ordering::Release);
        self.stopped.store(false, Ordering::Relaxed);
    }
}

/// Position within the beat (0..24) of the pulse that made the counter
/// reach `count`, for a sender of the given beat phase.
fn pulse_position(count: u64, phase: u64) -> u64 {
    (count % PULSES_PER_BEAT + PULSES_PER_BEAT - phase % PULSES_PER_BEAT) % PULSES_PER_BEAT
}

/// Internal timing resolution: one "wake" is 1/12 of a beat (a
/// triplet-sixteenth note), the coarsest grid that represents both the
/// binary note lengths (1/2, 1/4, 1/8, 1/16 of a beat) and the ternary
/// ones (triplets: 1/3, 2/3, 1/6 of a beat) exactly.
const WAKES_PER_BEAT: u64 = 12;

/// MIDI clock pulses per wake (24 ppqn ÷ 12 wakes per beat).
const PULSES_PER_WAKE: u64 = 2;

/// Tolerance for the tempo accumulator comparison: a twelfth of a beat is
/// not exactly representable in f64, so without it a step could slip by
/// one wake when the sum lands just below 1.0.
const ACC_EPSILON: f64 = 1e-9;

/// A clock pulse older than this means the clock stopped: the metronome
/// falls back to its internal tempo, keeping the last synced BPM.
const CLOCK_FALLBACK: Duration = Duration::from_millis(2_000);

/// A pulse seen more recently than this means a clock is streaming and
/// the metronome should engage sync on its next wake.
const CLOCK_ENGAGE_WINDOW: Duration = Duration::from_millis(750);

/// Current wall-clock time in ns since the Unix epoch.
fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

/// Current wall-clock time in milliseconds since the Unix epoch (f64), the
/// reference clock the frontend calibrates against (see `now_epoch_ms`).
fn epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

/// Current Rust wall-clock time in epoch milliseconds (f64). The frontend
/// calibrates its `performance.now()` offset against it (the measurement with
/// the smallest round-trip wins) and converts the `due_at_ms` announcements
/// to local time. No per-tick exchange: the clock is read only by the
/// periodic calibration.
#[tauri::command]
pub fn now_epoch_ms() -> f64 {
    epoch_ms()
}

/// Registers one MIDI clock pulse (0xF8, 24 ppqn): counts it and smooths
/// the observed interval into the period estimate. `now_ns` is the
/// wall-clock time in ns (separated so the math is testable).
fn register_pulse(clock: &ClockState, now_ns: u64) {
    let previous = clock.last_pulse_ns.swap(now_ns, Ordering::Relaxed);
    clock.pulses.fetch_add(1, Ordering::Relaxed);
    if previous == 0 {
        return; // first pulse ever: no interval to measure yet
    }
    let interval = now_ns.saturating_sub(previous);
    // Plausible intervals only (at 20–300 BPM a pulse takes 8–500 ms):
    // the first real interval seeds the average, later ones are smoothed.
    if !(4_000_000..2_000_000_000).contains(&interval) {
        return;
    }
    let previous_period = clock.period_ns.load(Ordering::Relaxed);
    let smoothed = if previous_period == 0 {
        interval
    } else {
        (previous_period * 3 + interval) / 4
    };
    clock.period_ns.store(smoothed, Ordering::Relaxed);
}

/// Handles a MIDI clock pulse (0xF8) received on any input port. In
/// `Input` mode only pulses from the selected port are accepted; `Off`
/// and `Master` modes ignore incoming clocks entirely (in master mode
/// our own broadcast could otherwise loop back through a device set to
/// thru).
pub fn on_clock_pulse(state: &MetronomeState, input_name: &str) {
    if !state.clock_accepts(input_name) {
        return;
    }
    register_pulse(&state.clock, now_ns());
    // A pulse means the sender is streaming again
    state.clock.stopped.store(false, Ordering::Relaxed);
}

/// Handles a MIDI Start (0xFA) message: the sender's song restarts, its
/// next pulse is the first of a beat — re-anchors the grid so the
/// metronome's beats align with the sender's.
pub fn on_clock_start(state: &MetronomeState, input_name: &str) {
    if !state.clock_accepts(input_name) {
        return;
    }
    state.clock.song_position.store(0, Ordering::Release);
    state.clock.anchor_transport(0);
}

/// Handles a MIDI Continue (0xFB) message: the sender resumes from the
/// position given by its last Song Position Pointer (the start of a beat
/// when none was received) — re-anchors the grid on that position.
pub fn on_clock_continue(state: &MetronomeState, input_name: &str) {
    if !state.clock_accepts(input_name) {
        return;
    }
    let spp = state
        .clock
        .song_position
        .swap(0, Ordering::AcqRel)
        .saturating_sub(1);
    state.clock.anchor_transport(spp * PULSES_PER_SPP_UNIT);
}

/// Handles a MIDI Song Position Pointer (0xF2): remembers the position
/// (in sixteenth notes) the next Continue resumes from.
pub fn on_song_position(state: &MetronomeState, input_name: &str, sixteenths: u16) {
    if !state.clock_accepts(input_name) {
        return;
    }
    state
        .clock
        .song_position
        .store(sixteenths as u64 + 1, Ordering::Release);
}

/// Handles a MIDI Stop (0xFC) message: marks the clock stopped so the
/// metronome falls back to its internal tempo immediately instead of
/// waiting for the pulse timeout.
pub fn on_clock_stop(state: &MetronomeState, input_name: &str) {
    if !state.clock_accepts(input_name) {
        return;
    }
    state.clock.stopped.store(true, Ordering::Relaxed);
}

/// Tempo measured from the clock's smoothed pulse period (24 ppqn),
/// clamped to the metronome's BPM range. 0 means "unknown yet" (no
/// measurable interval has been observed).
fn measured_bpm(clock: &ClockState) -> u32 {
    let period = clock.period_ns.load(Ordering::Relaxed);
    if period == 0 {
        return 0;
    }
    let bpm = (2_500_000_000.0 / period as f64).round() as u32; // 60e9 / (24 × period)
    bpm.clamp(20, 300)
}

impl LaunchQuantize {
    /// Compact encoding for the atomic the metronome thread reads on every
    /// wake (like `ClockMode`, atomics avoid lock contention with the
    /// timing loop).
    fn encode(self) -> u8 {
        match self {
            LaunchQuantize::Off => 0,
            LaunchQuantize::Beat => 1,
            LaunchQuantize::Bar => 2,
        }
    }

    fn decode(value: u8) -> Self {
        match value {
            0 => LaunchQuantize::Off,
            2 => LaunchQuantize::Bar,
            _ => LaunchQuantize::Beat,
        }
    }
}

pub struct MetronomeState {
    /// True while a metronome thread should be running. The thread owning
    /// the current `generation` resets it when it exits.
    pub running: Arc<AtomicBool>,
    /// Handle of the last spawned thread, with its generation: `stop_metronome`
    /// takes it to wait for the thread it just stopped, so a stop completes
    /// before the command returns and an immediate restart cannot overlap the
    /// outgoing thread's last wake.
    handle: Mutex<Option<(u64, thread::JoinHandle<()>)>>,
    /// Incremented by every start and every stop: a thread keeps looping
    /// only while the generation it was spawned with is still current, so
    /// a stop immediately followed by a start can never leave two threads
    /// stepping the synths (the old one sees a stale generation and exits).
    generation: Arc<AtomicU64>,
    pub bpm: Arc<AtomicU32>,
    /// MIDI clock sync state, fed by the MIDI input callbacks and consumed
    /// by the metronome thread.
    pub clock: ClockState,
    /// Current clock mode, encoded as a u8 (see `ClockMode`): read by the
    /// metronome thread on every wake and changed by a config reload at
    /// any time.
    mode: Arc<AtomicU8>,
    /// Input port name the sync follows in `Input` mode (exact match with
    /// the names reported by the MIDI input listeners). Rarely read or
    /// written, so a mutex is fine here.
    source: Arc<Mutex<Option<String>>>,
    /// Global launch quantization, encoded as a u8 (see `LaunchQuantize`):
    /// read by the metronome thread on every wake and changed by the UI at
    /// any time.
    launch_quantize: Arc<AtomicU8>,
}

impl Default for MetronomeState {
    fn default() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
            generation: Arc::new(AtomicU64::new(0)),
            bpm: Arc::new(AtomicU32::new(120)),
            clock: ClockState::default(),
            mode: Arc::new(AtomicU8::new(ClockMode::Auto.encode())),
            source: Arc::new(Mutex::new(None)),
            launch_quantize: Arc::new(AtomicU8::new(LaunchQuantize::default().encode())),
        }
    }
}

impl MetronomeState {
    /// Current clock mode.
    pub fn clock_mode(&self) -> ClockMode {
        ClockMode::decode(self.mode.load(Ordering::Relaxed))
    }

    /// Applies a clock mode, and the input port it follows in `Input`
    /// mode.
    pub fn apply_clock_mode(&self, mode: ClockMode, source: Option<String>) {
        self.mode.store(mode.encode(), Ordering::Relaxed);
        *self.source.lock_safe() = source;
    }

    /// The input port name the clock sync follows in `Input` mode.
    pub fn clock_source(&self) -> Option<String> {
        self.source.lock_safe().clone()
    }

    /// Current global launch quantization.
    pub fn launch_quantize(&self) -> LaunchQuantize {
        LaunchQuantize::decode(self.launch_quantize.load(Ordering::Relaxed))
    }

    /// Applies a global launch quantization.
    pub fn apply_launch_quantize(&self, mode: LaunchQuantize) {
        self.launch_quantize.store(mode.encode(), Ordering::Relaxed);
    }

    /// Whether an incoming clock message from `input_name` should be
    /// handled, given the current clock mode.
    fn clock_accepts(&self, input_name: &str) -> bool {
        match self.clock_mode() {
            ClockMode::Auto => true,
            ClockMode::Input => self.clock_source().is_some_and(|s| s == input_name),
            ClockMode::Off | ClockMode::Master => false,
        }
    }

    /// Claims the right to start a metronome thread: returns the new
    /// generation, or `None` when a thread is already running. Atomic, so
    /// two concurrent starts spawn a single thread.
    fn claim_start(&self) -> Option<u64> {
        self.running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(self.generation.fetch_add(1, Ordering::AcqRel) + 1)
    }

    /// Requests the running thread to stop (it exits at its next wake, or
    /// right after the wake it is running).
    fn request_stop(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.running.store(false, Ordering::Release);
    }

    /// Waits for the thread stopped by `request_stop` to be gone. Bounded by the
    /// wake in progress: the loop checks the generation right before waiting.
    ///
    /// Only a thread whose generation is stale is joined: if a start sneaked in
    /// between the stop request and here (it owns the engine again), its thread
    /// is not stopping and joining it would block forever. The check and the
    /// take happen under the same lock as the start, so the two cannot
    /// interleave.
    fn join_thread(&self) {
        let mut slot = self.handle.lock_safe();
        let stale = slot
            .as_ref()
            .is_some_and(|(generation, _)| *generation != self.generation.load(Ordering::Acquire));
        if !stale {
            return;
        }
        if let Some((_, handle)) = slot.take() {
            drop(slot);
            let _ = handle.join();
        }
    }
}

/// Stops every synth the engine was driving and releases the notes it holds:
/// a synth that is playing, waiting for its launch boundary, or holding a
/// sounding note the engine stopped tracking. Returns the ids that were
/// actually stopped (sorted), so the caller can tell the UI.
///
/// This is the single teardown path of the transport: the normal stop, the
/// metronome thread's unexpected exit and the tick's "no grid to read" guard
/// all go through it, so a dead or silent engine can never leave a note
/// ringing. It locks the synths only, so it must not be called from a context
/// that already holds them.
fn stop_all_synths(state: &SynthState, midi: &MidiState) -> Vec<u32> {
    let mut stopped = Vec::new();
    {
        let mut synths = state.synths.lock_safe();
        for synth in synths.values_mut() {
            // The state flags are set before the messages are sent (see
            // `apply_plan` / `fire_articulation`), so they are a superset of
            // what actually reached the instrument: releasing them is enough.
            let holding_a_note = synth.playback.note_is_on
                || synth.playback.poly_voices.iter().any(|v| v.note_is_on);
            if synth.playback_state() == SynthPlaybackState::Stopped && !holding_a_note {
                continue;
            }
            synth.stop_playback(midi);
            stopped.push(synth.id);
        }
    }
    stopped.sort_unstable();
    stopped
}

/// Stops the whole engine and tells the UI which synths it stopped, so no
/// card is left shown as armed or playing when nothing drives it anymore.
/// Returns the stopped ids.
fn stop_engine(app: &AppHandle) -> Vec<u32> {
    let stopped = stop_all_synths(&app.state::<SynthState>(), &app.state::<MidiState>());
    for &id in &stopped {
        let _ = app.emit("synth-stopped", SynthStopped { id });
    }
    stopped
}

/// Ids of the synths to step this wake, ascending: the send order of a wake is
/// then reproducible instead of following the map's arbitrary order (two synths
/// sharing a port and a channel must behave the same from one run to the next,
/// and a renumbering rebuilds the map). `order` is reused, so a wake does not
/// allocate.
fn step_order(synths: &HashMap<u32, Synth>, order: &mut Vec<u32>) {
    order.clear();
    order.extend(synths.keys().copied());
    order.sort_unstable();
}

/// Clears `running` when the metronome thread exits — normally or by a
/// panic — unless a newer thread has been started meanwhile. Without it a
/// panicking thread would leave `running` stuck at true, and every later
/// `start_metronome` would return early: the metronome could never run
/// again.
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

/// Tears the transport down when the metronome thread exits without being
/// asked to (a panic in the wake body): the stop path never ran, so the synths
/// would otherwise keep their notes on, with the UI showing them as playing
/// and no clock left to release them. `expected_exit` disables it on the normal
/// path, where `stop_metronome` already released everything, and a newer thread
/// (a stop immediately followed by a start) keeps ownership of the synths.
struct TransportGuard {
    app: AppHandle,
    generation: Arc<AtomicU64>,
    mine: u64,
    expected_exit: bool,
}

impl Drop for TransportGuard {
    fn drop(&mut self) {
        if self.expected_exit || self.generation.load(Ordering::Acquire) != self.mine {
            return;
        }
        stop_engine(&self.app);
    }
}

/// Duration of one wake (1/12 beat) at `bpm`, in nanoseconds — exact to
/// the nanosecond: the historical whole-millisecond division
/// (`60000 / bpm / 12`) truncated twice and ran 1.6 % fast at 120 BPM
/// (41 ms instead of 41.67 ms) and up to 4 % fast at 300 BPM.
fn wake_period_ns(bpm: u32) -> u64 {
    60_000_000_000 / (bpm.max(1) as u64 * WAKES_PER_BEAT)
}

/// Absolute-deadline pacer: wakes are scheduled on a fixed timeline
/// (`next += period`) instead of sleeping a fixed duration after the work,
/// so the processing time of a wake (locks, MIDI, events) is absorbed
/// instead of accumulating into a tempo drift.
///
/// A late wake keeps that timeline. At most one wake slot is replayed
/// back-to-back (a short hiccup is absorbed without drifting): the wake jumps
/// to the last slot that is due and the slots that elapsed before it are
/// skipped and reported, so the caller advances its musical position by as
/// many wakes — the bar grid then stays on real time instead of either
/// sliding silently or firing a burst of catch-up steps.
struct Pacer {
    next: Instant,
}

impl Pacer {
    fn new() -> Self {
        Self {
            next: Instant::now(),
        }
    }

    /// Re-anchors the timeline on the present (after a clock-sync period,
    /// where the pulses drove the wakes).
    fn reset(&mut self) {
        self.next = Instant::now();
    }

    /// Advances the timeline by `period` and returns the deadline to wait for,
    /// plus the number of wake slots that elapsed without being replayed
    /// (`0` in the nominal case). `now` is passed in so the policy is
    /// testable.
    fn advance(&mut self, period: Duration, now: Instant) -> (Instant, u64) {
        self.next += period;
        if now <= self.next {
            return (self.next, 0);
        }
        // Late: the deadline has already passed. The timeline is kept (a short
        // hiccup is absorbed exactly, with no drift), and the wake jumps to the
        // last slot that is due now, so exactly one wake runs at once instead
        // of a burst. The slots in between elapsed without being played: they
        // are reported, so the caller moves its musical position with them and
        // the bar grid stays on real time.
        let period_ns = period.as_nanos().max(1);
        let skipped = (now.saturating_duration_since(self.next).as_nanos() / period_ns) as u64;
        self.next += Duration::from_nanos((skipped as u128 * period_ns) as u64);
        (self.next, skipped)
    }

    /// Advances by `period` and sleeps until the new deadline, returning the
    /// number of skipped wake slots (see [`Pacer::advance`]).
    fn wait(&mut self, period: Duration) -> u64 {
        let (deadline, skipped) = self.advance(period, Instant::now());
        sleep_until(deadline);
        skipped
    }
}

/// Sleeps until `deadline`: a coarse OS sleep, then a short yield loop for the
/// last `SPIN` of the wait. Shared with the gate scheduler, which needs the
/// same behaviour for its deferred Note Offs.
///
/// Why a hybrid wait, and why only this much (measured on an Apple M4, release
/// build, 200 wakes of 16.7 ms): `thread::sleep` overshoots its deadline by
/// 3.2 ms (p50) / 4.2 ms (p99), and an absolute `mach_wait_until` does exactly
/// the same — this is the system's wake-up latency for a sleeping thread, not
/// an API choice. The overshoot is a *constant*: the interval between two wakes
/// stays exact (the pacer targets an absolute grid), so the jitter the ear can
/// hear is the 1 ms spread of that latency, which no waiting policy removes.
/// The spin can only shave the constant part — recovering the whole 3.5 ms
/// would need a ~4 ms spin and cost ~10 % of a core, which is not worth a
/// delay nobody hears. It is therefore kept as a small safety net for a sleep
/// that returns *early* (the only case where the loop is entered on macOS:
/// ~60 µs per wake), not as a precision mechanism.
pub(crate) fn sleep_until(deadline: Instant) {
    const SPIN: Duration = Duration::from_micros(250);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let remaining = deadline - now;
        if remaining > SPIN {
            thread::sleep(remaining - SPIN);
        } else {
            thread::yield_now();
        }
    }
}

/// Planned timing of the current wake, known by the metronome thread: the
/// base instant of the timeline and the wake duration. `base` is `pacer.next`
/// on the internal/master timeline (exact), or `Instant::now()` when the
/// wakes are driven by an external MIDI clock (the next instant is only
/// estimated from the smoothed tempo).
///
/// `epoch_ms` and `now` are the two clocks read **together** at the top of the
/// wake: the announcements convert a monotonic instant to a wall-clock one with
/// that pair instead of re-reading both clocks per event, so every event of a
/// wake agrees on the same reference (a wall-clock step between two reads
/// cannot skew them against each other).
#[derive(Clone, Copy)]
struct WakeBase {
    base: Instant,
    period: Duration,
    epoch_ms: f64,
    now: Instant,
}

/// Per-synth wake timing used to announce the next step: the wake base plus
/// the synth's current step rate (wakes per beat of the synth's own tempo).
#[derive(Clone, Copy)]
struct WakeTiming {
    base: Instant,
    period: Duration,
    step_ratio: f64,
    epoch_ms: f64,
    now: Instant,
}

/// Number of wakes until the next step, from the post-step tempo accumulator
/// and the per-wake step rate (`step_ratio / WAKES_PER_BEAT`). At least one
/// wake: a step never follows itself within the same wake.
fn wakes_until_next_step(accumulator: f64, step_ratio: f64) -> u64 {
    let per_wake = step_ratio / WAKES_PER_BEAT as f64;
    if per_wake <= 0.0 {
        return WAKES_PER_BEAT; // defensive: a non-positive rate never steps
    }
    let need = 1.0 - ACC_EPSILON - accumulator;
    if need <= 0.0 {
        1
    } else {
        (need / per_wake).ceil().max(1.0) as u64
    }
}

/// Effective tempo accumulator after a step, as the caller applies it right
/// after the call: a note-length step rewinds it by the played length (keeping
/// the overshoot), the historical behavior leaves it as the carry. Used to
/// predict the wait until the next step without a side effect.
fn next_accumulator_after_step(accumulator: f64, note_length: Option<f64>) -> f64 {
    match note_length {
        Some(length_beats) => 1.0 - length_beats + accumulator,
        None => accumulator,
    }
}

/// Absolute due instant (epoch ms) and step duration (ms) of the next step,
/// derived from the planned wake timeline. `None` when no pixel is played
/// next (end of a one-shot sequence): the frontend then falls back to its
/// current behavior for that step. `now_epoch_ms`/`now` are passed in so the
/// math is testable.
fn next_step_announcement(
    end_pending: bool,
    accumulator: f64,
    step_ratio: f64,
    base: Instant,
    period: Duration,
    now_epoch_ms: f64,
    now: Instant,
) -> Option<(f64, f64)> {
    if end_pending {
        return None;
    }
    let k = wakes_until_next_step(accumulator, step_ratio);
    let step = period * k as u32;
    let due = base + step;
    let due_at_ms = now_epoch_ms + due.saturating_duration_since(now).as_secs_f64() * 1000.0;
    Some((due_at_ms, step.as_secs_f64() * 1000.0))
}

/// Announces the next step through `synth-pixel-upcoming`, a little before its
/// due instant, so the frontend can lead its cursor and the card's play-pattern
/// halo by the configured visual offset. Emitted on every step, rests included:
/// `cursor` is only set when the next step plays a pixel (during a rest the
/// cursor stays on its pixel), while `pattern_step` follows every step of the
/// pattern.
fn announce_next_pixel(
    synth: &mut Synth,
    note_length: Option<f64>,
    timing: Option<WakeTiming>,
    width: usize,
    height: usize,
    out: &mut WakeOutput,
) {
    let Some(timing) = timing else {
        return;
    };
    // The caller adjusts the accumulator right after a played step (note
    // lengths rewind it): predict from the effective post-step value. On a
    // rest nothing changes it.
    let next_accumulator =
        next_accumulator_after_step(synth.playback.tempo_accumulator, note_length);
    let Some((due_at_ms, step_ms)) = next_step_announcement(
        synth.playback.end_pending,
        next_accumulator,
        timing.step_ratio,
        timing.base,
        timing.period,
        timing.epoch_ms,
        timing.now,
    ) else {
        return;
    };

    let sequence = &synth
        .playback
        .cached_sequence
        .as_ref()
        .expect("just built")
        .sequence;
    if sequence.is_empty() {
        return;
    }
    let (cursor, pattern_step) = upcoming_targets(synth, sequence);
    synth.playback.upcoming_seq = synth.playback.upcoming_seq.wrapping_add(1);
    out.events.push(WakeEvent::Upcoming(PixelUpcoming {
        id: synth.id,
        cursor,
        w: width,
        h: height,
        due_at_ms,
        step_ms,
        seq: synth.playback.upcoming_seq,
        pattern_step,
    }));
}

/// Absolute due instant (epoch ms) of the next beat boundary, derived from the
/// planned wake timeline: `unit` wakes per beat unit, `wake` the current wake.
/// Right on a beat boundary (`wake % unit == 0`) the next one is `unit` wakes
/// away. `now_epoch_ms`/`now` are passed in so the math is testable.
fn next_beat_due_at_ms(
    unit: u64,
    wake: u64,
    base: Instant,
    period: Duration,
    now_epoch_ms: f64,
    now: Instant,
) -> f64 {
    let k = unit - (wake % unit); // 1..=unit; `unit` right on a beat boundary
    let due = base + period * k as u32;
    now_epoch_ms + due.saturating_duration_since(now).as_secs_f64() * 1000.0
}

/// Advances one playing synth by one wake of the master grid: start sync,
/// tempo accumulator, master-tempo quantize, and the step itself.
#[allow(clippy::too_many_arguments)] // flat by design: the wake context is threaded explicitly
fn tick_synth(
    app: &AppHandle,
    synth: &mut Synth,
    image: &DynamicImage,
    midi: &MidiState,
    tick: TickConfig,
    wake: u64,
    wake_base: Option<WakeBase>,
    out: &mut WakeOutput,
) {
    // Scene change: a synth that left the scene keeps playing until the
    // quantization boundary (the same one a started synth waits for), then
    // stops without playing the first step of the next beat / bar. Off
    // stops on the next wake; Beat on the next beat; Bar on the next
    // downbeat. Individual stops, stop-all and the kill switch never set
    // this flag and stay immediate.
    if synth.playback.stop_pending {
        let (beat_in_bar, is_beat_boundary) = beat_position(tick.time_signature, wake);
        if should_launch(tick.launch_quantize, beat_in_bar, is_beat_boundary) {
            synth.stop_playback(midi);
            out.stopped(synth.id);
            return;
        }
    }

    let step_ratio = step_ratio_for(&synth.config, tick.time_signature);
    let timing = wake_base.map(|b| WakeTiming {
        base: b.base,
        period: b.period,
        step_ratio,
        epoch_ms: b.epoch_ms,
        now: b.now,
    });

    // Launch gate: a synth just started has not played its first pixel yet
    // (start_pending). The global launch quantization decides when it may
    // go: Off plays on this wake, Beat on a beat boundary, Bar on a
    // downbeat (see `should_launch`). While waiting the synth is armed (the
    // UI blinks its play button). Nothing is accumulated until the launch;
    // the releasing wake then plays the first pixel like a regular step.
    if synth.playback.start_pending {
        let (beat_in_bar, is_beat_boundary) = beat_position(tick.time_signature, wake);
        if !should_launch(tick.launch_quantize, beat_in_bar, is_beat_boundary) {
            return;
        }
        synth.playback.start_pending = false;
        synth.playback.armed = false;
        synth.playback.playing = true;
        synth.playback.tempo_accumulator = 0.0;
        let outcome = step_synth_once(app, synth, image, midi, tick, timing, out);
        if let Some(length_beats) = outcome.length {
            synth.playback.tempo_accumulator = 1.0 - length_beats;
        }
        // Playback transition: tell the UI so the blinking play button turns
        // into the normal playing state. Guarded: an empty selection makes
        // the first step stop the synth again (it already emitted
        // `synth-stopped`), and no "playing" must be reported then.
        if synth.playback.playing {
            out.events.push(WakeEvent::State(SynthStateEvent {
                id: synth.id,
                state: SynthPlaybackState::Playing,
            }));
        }
        return;
    }

    // Tempo desynchronization: each wake adds a twelfth of the synth's
    // step rate to its accumulator (one beat = 12 wakes); the synth
    // advances when at least one full step has accumulated (e.g. ratio
    // 0.5 = one pixel every two beats). The quantize only snapped the rate
    // above: it never forces a step on a boundary, so a note in progress
    // always runs its full length (see `wake_fires`).
    let Some(carry) = wake_fires(&mut synth.playback.tempo_accumulator, step_ratio) else {
        return;
    };

    let outcome = step_synth_once(app, synth, image, midi, tick, timing, out);
    if let Some(length_beats) = outcome.length {
        // Note lengths enabled: the played pixel occupies exactly its
        // note's duration. Rewind the accumulator so the next pixel is due
        // after `length_beats` beats of the synth's own tempo — keeping
        // the overshoot of this step, so a ratio off the wake grid (4/3...)
        // does not drift against the master over time.
        synth.playback.tempo_accumulator = 1.0 - length_beats + carry;
    }
}

#[tauri::command]
pub fn set_metronome_bpm(state: tauri::State<MetronomeState>, bpm: u32) {
    let clamped = bpm.clamp(20, 300);
    state.bpm.store(clamped, Ordering::Relaxed);
}

/// Sets the global launch quantization (see `LaunchQuantize`): applied
/// live, read by the metronome thread on its next wake. Persisted with the
/// session (not the config file).
#[tauri::command]
pub fn set_launch_quantize(state: tauri::State<MetronomeState>, mode: LaunchQuantize) {
    state.apply_launch_quantize(mode);
}

/// The current global launch quantization, for the UI to hydrate its
/// segmented control at startup.
#[tauri::command]
pub fn get_launch_quantize(state: tauri::State<MetronomeState>) -> LaunchQuantize {
    state.launch_quantize()
}

#[tauri::command]
pub fn start_metronome(app: AppHandle, state: tauri::State<MetronomeState>) {
    let Some(my_generation) = state.claim_start() else {
        return; // already running
    };

    let running = state.running.clone();
    let generation = state.generation.clone();
    let bpm = state.bpm.clone();
    let clock = state.clock.clone();
    let mode = state.mode.clone();

    let spawned = thread::Builder::new()
        .name("wysiwyl-metronome".into())
        .spawn(move || {
            let _running = RunningGuard {
                running: running.clone(),
                generation: generation.clone(),
                mine: my_generation,
            };
            let mut transport = TransportGuard {
                app: app.clone(),
                generation: generation.clone(),
                mine: my_generation,
                expected_exit: false,
            };
            run_metronome(&app, &generation, my_generation, &bpm, &clock, &mode);
            // The loop only returns once the stop was requested: `stop_metronome`
            // already tore the transport down, nothing is left to do here.
            transport.expected_exit = true;
            drop(transport);
        });
    match spawned {
        Ok(handle) => *state.handle.lock_safe() = Some((my_generation, handle)),
        // No thread: release the claim so a later start can retry
        Err(_) => state.running.store(false, Ordering::Release),
    }
}

/// Body of the metronome thread: loops while `my_generation` is current.
fn run_metronome(
    app: &AppHandle,
    generation: &AtomicU64,
    my_generation: u64,
    bpm: &AtomicU32,
    clock: &ClockState,
    mode: &AtomicU8,
) {
    // One "wake" is 1/12 of a beat (a triplet-sixteenth note): wakes with
    // wake % WAKES_PER_BEAT == 0 are beat boundaries, reported to the UI
    // as metronome ticks. While a MIDI clock streams (clock_mode), the
    // wakes are driven by its pulses (PULSES_PER_WAKE per wake); in master
    // mode the thread broadcasts its own pulses (24 per quarter note) on
    // the same absolute timeline; otherwise it paces itself on its BPM.
    let mut wake: u64 = 0;
    // Sequence number of the next `metronome-tick`: a monotonic ordering key
    // for the frontend, unaffected by time-signature changes and by the DAW
    // transport's wake re-anchor (a Start/Continue rewinds `wake`).
    let mut beat_seq: u64 = 0;
    let mut clock_mode = false;
    let mut last_pulses: u64 = 0;
    let mut last_synced_bpm: u32 = 0;
    let mut pacer = Pacer::new();
    // Whether this wake is broadcasting the master clock; transport
    // messages (Start/Stop) are sent on the engage/disengage transitions,
    // including the thread's own start and exit.
    let mut was_master = false;
    // Outbound work of the current wake, reused across wakes (see WakeOutput):
    // cleared at the top of each iteration, flushed once the locks are released.
    let mut out = WakeOutput::default();
    // Reused buffer of the wake's stepping order (see `step_order`).
    let mut waking_ids: Vec<u32> = Vec::new();
    let alive = || generation.load(Ordering::Acquire) == my_generation;

    while alive() {
        out.clear();
        // Profiling-only: the instant this wake was due, and the start of its
        // body (both a no-op in a normal build). With an external MIDI clock
        // there is no planned instant: the lateness is not measured.
        profiling::set_wake_deadline(if clock_mode { None } else { Some(pacer.next) });
        let profile_wake = profiling::stamp();
        // --- Clock mode, read live so UI changes apply ---
        let mode = ClockMode::decode(mode.load(Ordering::Relaxed));
        let master = mode == ClockMode::Master;
        if master != was_master {
            let _ = app.emit(
                "metronome-sync",
                MetronomeSync {
                    master: Some(master),
                    ..Default::default()
                },
            );
            if master {
                // The followers start their bar on the first clock pulse
                // after the Start message, sent right below with this
                // wake's body: align our own grid on a beat too
                wake = wake.next_multiple_of(WAKES_PER_BEAT);
                midi::broadcast_realtime(app, midi::MIDI_START);
            } else {
                midi::broadcast_realtime(app, midi::MIDI_STOP);
            }
            was_master = master;
        }

        // Master clock: the first of the wake's two pulses is sent with the
        // wake body, so the pulse a follower counts as a beat coincides
        // with our own beat (the second one is sent mid-wake, below)
        if master {
            midi::broadcast_realtime(app, midi::MIDI_CLOCK);
        }

        // --- Wake body (shared by all timing sources) ---
        // The configuration snapshot is read before the image and synth
        // locks: the config lock is never nested under them (locks.rs).
        let tick = TickConfig::read(app);

        // Planned timing of this wake, for the next-step / next-beat
        // announcements: the exact pacer deadline on the internal/master
        // timeline, or the present when the wakes follow an external MIDI
        // clock (its next instant is only estimated from the smoothed tempo).
        // The period is re-read live so a tempo change is reflected on the
        // next emission.
        let wake_period = Duration::from_nanos(wake_period_ns(bpm.load(Ordering::Relaxed)));
        // The wake's clock reference: both clocks read once, back to back, for
        // every announcement of this wake (see WakeBase).
        let now = Instant::now();
        let wake_base = Some(WakeBase {
            base: if clock_mode { now } else { pacer.next },
            period: wake_period,
            epoch_ms: epoch_ms(),
            now,
        });

        // Beat boundary of the current time signature (the beat unit is the
        // signature's denominator note): report the position in the measure
        // to the UI. One event per beat, never per wake. The absolute beat
        // counter follows the master / external clock exactly like the
        // wakes, so it stays correct across a tempo or signature change.
        //
        // In DAW sync mode the counter follows the external clock: the
        // measure's origin is the moment the metronome engaged the clock
        // (the sender's Start/Song Position Pointer realigns the grid, but
        // nothing else does), so `beat_in_bar`/`downbeat` are relative to
        // that engagement, not to the DAW's absolute song position.
        let unit = wakes_per_unit(tick.time_signature).max(1);
        if wake.is_multiple_of(unit) {
            let beats_per_bar = tick.time_signature.numerator() as u64;
            let beat = wake / unit;
            let beat_in_bar = beat % beats_per_bar;
            // Monotonic ordering key: this tick takes the current value, the
            // upcoming beat (the next tick) is announced with the next one.
            let seq = beat_seq;
            beat_seq = beat_seq.wrapping_add(1);
            let _ = app.emit(
                "metronome-tick",
                MetronomeBeat {
                    seq,
                    beat,
                    beat_in_bar,
                    beats_per_bar,
                    downbeat: beat_in_bar == 0,
                },
            );
            // Announce the next beat ahead of the sound (the frontend lights
            // the LED / ring at `due - cursor_lead_ms`): the same predictive
            // trick as `synth-pixel-upcoming` for the playback cursor. The
            // tick above stays authoritative and corrects the display.
            if let Some(wb) = wake_base {
                let next_beat = beat + 1;
                let due_at_ms =
                    next_beat_due_at_ms(unit, wake, wb.base, wb.period, wb.epoch_ms, wb.now);
                let _ = app.emit(
                    "metronome-upcoming",
                    MetronomeUpcoming {
                        seq: beat_seq,
                        beat: next_beat,
                        beat_in_bar: next_beat % beats_per_bar,
                        beats_per_bar,
                        due_at_ms,
                        step_ms: wb.period.as_secs_f64() * unit as f64 * 1000.0,
                    },
                );
            }
        }

        // --- Advancing active synths over the image ---
        let image_state = app.state::<ImageState>();
        let synth_state = app.state::<SynthState>();
        let midi_state = app.state::<MidiState>();

        // Image then synths, in the mandated order (see locks.rs): this
        // loop holds both while stepping every synth. The MIDI messages and
        // the UI events are only queued here and flushed below, once both
        // locks are released: the gate scheduler and the commands calling
        // `with_locked_synth` then wait for the note decisions only, never for
        // a port send or a webview dispatch.
        {
            let processed = image_state.processed.lock_safe();
            match processed.as_ref() {
                Some(image) => {
                    let mut synths = synth_state.synths.lock_safe();
                    step_order(&synths, &mut waking_ids);
                    for id in &waking_ids {
                        let Some(synth) = synths.get_mut(id) else {
                            continue;
                        };
                        // Armed synths (start_pending) are ticked too, so the
                        // launch gate is evaluated on every wake.
                        if synth.playback.playing || synth.playback.start_pending {
                            tick_synth(
                                app,
                                synth,
                                image,
                                &midi_state,
                                tick,
                                wake,
                                wake_base,
                                &mut out,
                            );
                        }
                    }
                }
                None => {
                    // Nothing to read: the processed grid is being rebuilt (an
                    // image change puts it back, the frontend re-renders it
                    // right after) or the document has none. Ticking nothing
                    // would freeze a sounding synth with its note on and
                    // nothing left to release it, so stop it here instead of
                    // stalling silently.
                    for id in stop_all_synths(&synth_state, &midi_state) {
                        out.stopped(id);
                    }
                }
            }
            // The notes are sent with the synth lock still held (see
            // WakeOutput): a routing change must not interleave between the
            // flag update and the send.
            out.flush_notes(&midi_state);
        }
        // Locks released: tell the UI.
        out.flush_events(app);
        profiling::record_body(profile_wake.elapsed());

        wake += 1;

        // A mode change to Off or Master drops an active DAW sync
        if clock_mode && !matches!(mode, ClockMode::Auto | ClockMode::Input) {
            clock_mode = false;
            last_synced_bpm = 0;
            pacer.reset();
            let _ = app.emit(
                "metronome-sync",
                MetronomeSync {
                    synced: Some(false),
                    ..Default::default()
                },
            );
        }

        // A stop requested while the body ran: leave now rather than sleeping a
        // whole wake, so the thread is gone as soon as possible (a stop
        // followed by a start must not leave two threads sharing the grid).
        if !alive() {
            break;
        }

        // --- Timing source: master broadcast, external MIDI clock, or
        // internal pacing ---
        if master {
            // 24 pulses per quarter note = PULSES_PER_WAKE per wake, on the
            // absolute timeline: one sent with the wake body (above), the
            // other halfway. The BPM is re-read on every pulse so tempo
            // changes apply live. The two halves are half-wake slots: the
            // slots skipped by a stall convert back to whole wakes.
            let half = Duration::from_nanos(wake_period_ns(bpm.load(Ordering::Relaxed)) / 2);
            let mut skipped_halves = pacer.wait(half);
            midi::broadcast_realtime(app, midi::MIDI_CLOCK);
            let half = Duration::from_nanos(wake_period_ns(bpm.load(Ordering::Relaxed)) / 2);
            skipped_halves += pacer.wait(half);
            wake = wake.wrapping_add(skipped_halves / 2);
        } else if clock_mode {
            let collected = wait_for_wake_pulse(clock, &alive, &mut wake);
            if !alive() {
                break;
            }
            if !collected {
                // Clock stopped: fall back to the internal tempo, keeping
                // the last synced BPM, and wait a regular wake before the
                // next one
                clock_mode = false;
                last_synced_bpm = 0;
                let _ = app.emit(
                    "metronome-sync",
                    MetronomeSync {
                        synced: Some(false),
                        ..Default::default()
                    },
                );
                pacer.reset();
                pacer.wait(Duration::from_nanos(wake_period_ns(
                    bpm.load(Ordering::Relaxed),
                )));
            } else {
                // Tempo learned from the clock: propagate it to the
                // metronome's BPM so the UI display and an eventual internal
                // fallback both follow the DAW's project tempo.
                let measured = measured_bpm(clock);
                if measured >= 20 {
                    if measured != bpm.load(Ordering::Relaxed) {
                        bpm.store(measured, Ordering::Relaxed);
                    }
                    if measured != last_synced_bpm {
                        last_synced_bpm = measured;
                        let _ = app.emit(
                            "metronome-sync",
                            MetronomeSync {
                                synced: Some(true),
                                bpm: Some(measured),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        } else {
            // A stall that skipped wake slots moves the musical position with
            // the real time, so the bar grid (accent, boundaries) stays on the
            // master clock instead of sliding silently.
            let skipped = pacer.wait(Duration::from_nanos(wake_period_ns(
                bpm.load(Ordering::Relaxed),
            )));
            wake = wake.wrapping_add(skipped);

            // Opportunistic engagement (Auto and Input modes: in Input mode
            // the pulses of non-selected ports are already filtered out by
            // the input handlers): as soon as a clock streams, the next
            // wakes follow its pulses instead of the internal BPM
            let pulses = clock.pulses.load(Ordering::Relaxed);
            let streaming = matches!(mode, ClockMode::Auto | ClockMode::Input)
                && pulses > 0
                && pulses != last_pulses
                && now_ns().saturating_sub(clock.last_pulse_ns.load(Ordering::Relaxed))
                    < CLOCK_ENGAGE_WINDOW.as_nanos() as u64;
            if streaming {
                // Engage on the clock's next wake pulse rather than running
                // a step off its grid, aligned on the sender's beat when its
                // phase is known. A Start/Continue seen before the sync
                // engaged is stale as an anchor (its pulse is long gone —
                // following it would fire a burst of catch-up wakes), but
                // the phase it taught is kept.
                clock.started.store(false, Ordering::Release);
                let (anchor, mut engaged_wake) =
                    sync_engage_anchor(pulses, wake, clock.beat_origin());
                clock.anchor.store(anchor, Ordering::Release);
                if wait_for_wake_pulse(clock, &alive, &mut engaged_wake) {
                    clock_mode = true;
                    last_synced_bpm = 0; // first synced event emitted on the next wake
                    wake = engaged_wake;
                } else {
                    pacer.reset();
                }
            }
            last_pulses = pulses;
        }
    }

    // The thread only lives while a synth plays: if it stops while the
    // metronome is synced to a DAW clock, release the UI's tempo controls
    // (a later restart re-engages the sync if the clock streams again),
    // and stop broadcasting the master clock with a transport Stop so the
    // followers halt too.
    if was_master {
        let _ = app.emit(
            "metronome-sync",
            MetronomeSync {
                master: Some(false),
                ..Default::default()
            },
        );
        midi::broadcast_realtime(app, midi::MIDI_STOP);
    }
    if clock_mode {
        let _ = app.emit(
            "metronome-sync",
            MetronomeSync {
                synced: Some(false),
                ..Default::default()
            },
        );
    }
}

/// Waits until the MIDI clock reaches the next wake (PULSES_PER_WAKE
/// pulses past the anchor, 24 ppqn → one wake), then advances the anchor.
/// A Start/Continue received meanwhile re-anchors the grid on the sender's
/// position: the anchor is set by the input handler, `wake` here. Returns
/// false when the clock stopped (explicit Stop, or no pulse within
/// `CLOCK_FALLBACK`) or the metronome is being stopped.
fn wait_for_wake_pulse(clock: &ClockState, alive: &impl Fn() -> bool, wake: &mut u64) -> bool {
    let deadline = Instant::now() + CLOCK_FALLBACK;
    while Instant::now() < deadline && alive() {
        if clock.started.swap(false, Ordering::AcqRel) {
            *wake = clock.start_wake.load(Ordering::Acquire);
        }
        // Explicit Stop message: fall back without waiting for the timeout
        if clock.stopped.load(Ordering::Relaxed) {
            return false;
        }
        let anchor = clock.anchor.load(Ordering::Acquire);
        let target = anchor.wrapping_add(PULSES_PER_WAKE);
        if clock.pulses.load(Ordering::Acquire) >= target
            && clock
                .anchor
                .compare_exchange(anchor, target, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            // A transport message landing between the swap above and the
            // exchange: if it set the anchor this wake just consumed (the
            // anchor is still ours), this wake is its first one. If it
            // overwrote the anchor afterwards, the next wait handles it.
            if clock.started.load(Ordering::Acquire)
                && clock.anchor.load(Ordering::Acquire) == target
                && clock.started.swap(false, Ordering::AcqRel)
            {
                *wake = clock.start_wake.load(Ordering::Acquire);
            }
            return true;
        }
        thread::sleep(Duration::from_micros(250));
    }
    false
}

/// Phase alignment when the sync engages on a clock that is already
/// streaming. `phase` is the sender's beat phase learned from its last
/// Start / Song Position Pointer + Continue (see `ClockState::beat_phase`):
/// the next wake is anchored on the sender's next even pulse within the
/// beat, and the wake counter adopts the sender's position, so the
/// metronome's beats coincide with the sender's. Without a known phase (no
/// transport message seen) the internal phase is kept — no arbitrary jump.
/// Returns `(anchor, wake)`: the next wake runs with `wake` when the pulse
/// counter reaches `anchor + PULSES_PER_WAKE`.
fn sync_engage_anchor(pulses: u64, wake: u64, phase: Option<u64>) -> (u64, u64) {
    let Some(phase) = phase else {
        return (pulses, wake);
    };
    // Next pulse on the wake grid (even position), strictly after `pulses`
    let next = if pulse_position(pulses + 1, phase).is_multiple_of(PULSES_PER_WAKE) {
        pulses + 1
    } else {
        pulses + 2
    };
    (
        next - PULSES_PER_WAKE,
        pulse_position(next, phase) / PULSES_PER_WAKE,
    )
}

/// Stops the transport: the running thread exits at its next wake, and every
/// synth it was driving is stopped with its notes released **now**, so no note
/// outlives the engine. Callers that stop the synths themselves first (the
/// UI's idle path) find nothing left to do: the teardown is idempotent.
#[tauri::command]
pub fn stop_metronome(app: AppHandle, state: tauri::State<MetronomeState>) {
    // Release before stopping the clock: once `request_stop` has run, the
    // thread exits at its next wake and would no longer release anything.
    stop_engine(&app);
    state.request_stop();
    // Wait for it: the command returns once nothing is left driving the grid.
    state.join_thread();
}

#[tauri::command]
pub fn is_metronome_running(state: tauri::State<MetronomeState>) -> bool {
    state.running.load(Ordering::Relaxed)
}

/// Manually advances a synth's playhead by one pixel in its zone sequence,
/// playing the resulting pixel like a metronome tick would. Only usable
/// while the synth is paused. The notes played by a manual step have a
/// fixed duration — the pixel's note length when note lengths are enabled,
/// otherwise the synth's own step period (metronome interval divided by
/// its tempo ratio) — after which a Note Off is sent through the gate
/// scheduler (no thread per step).
#[tauri::command]
pub fn step_synth(
    app: AppHandle,
    id: u32,
    image_state: State<'_, ImageState>,
    synth_state: State<SynthState>,
    midi_state: State<MidiState>,
    metronome_state: State<'_, MetronomeState>,
) -> Result<(), AppError> {
    let beat_ns = wake_period_ns(metronome_state.bpm.load(Ordering::Relaxed)) * WAKES_PER_BEAT;
    // Read before the image and synth locks (see locks.rs)
    let tick = TickConfig::read(&app);

    // Image then synths, in the mandated order (see locks.rs).
    let image_guard = image_state.processed.lock_safe();
    let image = image_guard
        .as_ref()
        .ok_or_else(|| err("no_processed_image"))?;

    let mut synths = synth_state.synths.lock_safe();
    let synth = synths
        .get_mut(&id)
        .ok_or_else(|| err("synth_not_found").with_param("id", id))?;

    if synth.playback.playing {
        return Err(err("synth_is_playing").with_param("id", id));
    }

    let mut out = WakeOutput::default();
    let outcome = step_synth_once(&app, synth, image, &midi_state, tick, None, &mut out);

    // In the sustained articulation the notes are held for their full
    // duration, so schedule their Note Off: the pixel's note length when
    // note lengths are enabled, otherwise the synth's regular step period,
    // both scaled by the tempo ratio (e.g. ratio 0.5 = twice the metronome
    // period) and shifted by the note offset (the notes started that much
    // late, so their release must move by the same delay). In pizzicato the
    // gate scheduler (or the immediate Note Off when the gate is 0) already
    // released them. A step skipped by the play pattern (a rest) leaves the
    // sounding notes untouched.
    if outcome.played && synth.config.note_sustain {
        // Same step rate as the metronome tick: a note lasts the same time
        // whichever drives it (see `step_ratio_for`).
        let ratio = step_ratio_for(&synth.config, tick.time_signature);
        let beats = outcome.length.unwrap_or(1.0);
        let step_ns = ((beat_ns as f64) * beats / ratio).round().max(1.0) as u64;
        let delay = Duration::from_nanos(step_ns)
            + note_offset_delay(synth.config.note_offset, beat_ns, ratio, beats);
        match &outcome.deferred {
            Some((generation, state)) => schedule_state_note_offs(
                &app,
                synth.uid,
                *generation,
                synth.config.midi_port,
                synth.config.channel,
                state,
                delay,
                true,
            ),
            None => schedule_note_offs(&app, synth, delay, true),
        }
    }
    // The notes are sent with the locks still held (see WakeOutput), then the
    // UI is told once they are released.
    out.flush_notes(&midi_state);
    drop(synths);
    drop(image_guard);
    out.flush_events(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ChannelVoice, PlayPattern, RecordedNote};

    const BOUNDS: [(u8, u8); 3] = [(21, 47), (48, 71), (72, 108)];

    #[test]
    fn should_launch_off_always_fires() {
        // Off never waits: the synth goes on the very next wake.
        for beat_in_bar in 0..7u64 {
            assert!(should_launch(LaunchQuantize::Off, beat_in_bar, true));
            assert!(should_launch(LaunchQuantize::Off, beat_in_bar, false));
        }
    }

    #[test]
    fn should_launch_beat_waits_for_a_beat_boundary() {
        assert!(should_launch(LaunchQuantize::Beat, 0, true));
        assert!(should_launch(LaunchQuantize::Beat, 3, true));
        // A wake inside a beat is not a launch point
        assert!(!should_launch(LaunchQuantize::Beat, 3, false));
    }

    #[test]
    fn should_launch_bar_waits_for_the_downbeat() {
        assert!(should_launch(LaunchQuantize::Bar, 0, true));
        assert!(!should_launch(LaunchQuantize::Bar, 1, true));
        assert!(!should_launch(LaunchQuantize::Bar, 0, false));
    }

    #[test]
    fn beat_position_follows_the_time_signature() {
        let sig = TimeSignature::FourFour;
        let unit = wakes_per_unit(sig);
        assert_eq!(unit, 12); // quarter-note beats
        for beat in 0..sig.numerator() as u64 {
            for w in 0..unit {
                let wake = beat * unit + w;
                let (beat_in_bar, boundary) = beat_position(sig, wake);
                assert_eq!(beat_in_bar, beat, "wake {wake}");
                assert_eq!(boundary, w == 0, "wake {wake}");
            }
        }
        // Wraps back to the downbeat one bar later
        assert_eq!(beat_position(sig, 4 * unit), (0, true));
    }

    #[test]
    fn launch_quantization_counts_one_beat_per_beat_and_one_bar_per_bar() {
        // Across several signatures (including a compound 7/8), a full bar
        // of wakes must fire Beat once per beat, Bar once per bar and Off
        // on every wake.
        for sig in [
            TimeSignature::FourFour,
            TimeSignature::ThreeFour,
            TimeSignature::SevenEight,
        ] {
            let bar = bar_wakes(sig);
            let mut beat_fires = 0u64;
            let mut bar_fires = 0u64;
            let mut off_fires = 0u64;
            for wake in 0..bar {
                let (beat_in_bar, boundary) = beat_position(sig, wake);
                if should_launch(LaunchQuantize::Beat, beat_in_bar, boundary) {
                    beat_fires += 1;
                }
                if should_launch(LaunchQuantize::Bar, beat_in_bar, boundary) {
                    bar_fires += 1;
                }
                if should_launch(LaunchQuantize::Off, beat_in_bar, boundary) {
                    off_fires += 1;
                }
            }
            assert_eq!(
                beat_fires,
                sig.numerator() as u64,
                "beat launches for {sig:?}"
            );
            assert_eq!(bar_fires, 1, "bar launches for {sig:?}");
            assert_eq!(off_fires, bar, "off launches for {sig:?}");
        }
    }

    #[test]
    fn a_fresh_metronome_launches_every_mode_on_its_first_wake() {
        // The metronome starts on beat 1 (wake 0): an armed synth goes at
        // once whatever the mode, which defines the measure's first beat.
        for sig in [
            TimeSignature::FourFour,
            TimeSignature::ThreeFour,
            TimeSignature::SevenEight,
        ] {
            let (beat_in_bar, boundary) = beat_position(sig, 0);
            assert_eq!((beat_in_bar, boundary), (0, true), "wake 0 for {sig:?}");
            for mode in [
                LaunchQuantize::Off,
                LaunchQuantize::Beat,
                LaunchQuantize::Bar,
            ] {
                assert!(
                    should_launch(mode, beat_in_bar, boundary),
                    "{mode:?} at wake 0"
                );
            }
        }
    }

    #[test]
    fn wakes_until_next_step_follows_the_step_rate() {
        // One step per beat (ratio 1.0): a full beat = 12 wakes
        assert_eq!(wakes_until_next_step(0.0, 1.0), 12);
        // Half speed: one pixel every two beats
        assert_eq!(wakes_until_next_step(0.0, 0.5), 24);
        // 3/2: eight wakes to the next step
        assert_eq!(wakes_until_next_step(0.0, 1.5), 8);
        // A leftover accumulator shortens the wait
        assert_eq!(wakes_until_next_step(0.5, 1.0), 6);
        // Note lengths: a quarter step already elapsed, 0.25 beat left → 3 wakes
        assert_eq!(wakes_until_next_step(0.75, 1.0), 3);
        // Overshoot (accumulator at/above the threshold): at least one wake
        assert_eq!(wakes_until_next_step(1.0, 1.0), 1);
        assert_eq!(wakes_until_next_step(1.5, 1.0), 1);
        // Defensive: a non-positive rate never steps, fall back to a beat
        assert_eq!(wakes_until_next_step(0.0, 0.0), WAKES_PER_BEAT);
    }

    #[test]
    fn next_step_announcement_derives_from_the_planned_instant() {
        let base = Instant::now();
        let period = Duration::from_millis(40);
        // Ratio 1.0, fresh accumulator: 12 wakes of 40 ms → 480 ms step
        let (due_at_ms, step_ms) =
            next_step_announcement(false, 0.0, 1.0, base, period, 1_000_000.0, base).unwrap();
        assert!((step_ms - 480.0).abs() < 1e-9);
        // The due instant is the planned base + the step duration (absolute)
        assert!((due_at_ms - 1_000_480.0).abs() < 1e-6);

        // A base in the past yields the remaining time, not the full step
        let past = base - Duration::from_millis(100);
        let (due_at_ms, step_ms) =
            next_step_announcement(false, 0.0, 1.0, past, period, 1_000_000.0, base).unwrap();
        assert!((step_ms - 480.0).abs() < 1e-9);
        assert!((due_at_ms - 1_000_380.0).abs() < 1e-6);
    }

    #[test]
    fn next_beat_due_at_ms_points_at_the_next_boundary() {
        let base = Instant::now();
        let period = Duration::from_millis(40);
        // 4/4 → 12 wakes per beat. Right on a beat boundary, the next beat is
        // a full beat away (12 × 40 ms = 480 ms).
        let due = next_beat_due_at_ms(12, 12, base, period, 1_000_000.0, base);
        assert!((due - 1_000_480.0).abs() < 1e-6);
        // Mid-beat (3 wakes in) the next boundary is 9 wakes away (360 ms).
        let due = next_beat_due_at_ms(12, 3, base, period, 1_000_000.0, base);
        assert!((due - 1_000_360.0).abs() < 1e-6);
        // A base in the past yields the remaining time, not the full beat.
        let past = base - Duration::from_millis(100);
        let due = next_beat_due_at_ms(12, 12, past, period, 1_000_000.0, base);
        assert!((due - 1_000_380.0).abs() < 1e-6);
    }

    /// The announcement follows the accumulator only: the quantize no longer
    /// forces a step on a boundary, so announcing one there would make the
    /// cursor jump ahead of a step that does not exist.
    #[test]
    fn next_step_announcement_ignores_the_quantize_boundary() {
        let base = Instant::now();
        let period = Duration::from_millis(40);
        let (_, step_ms) =
            next_step_announcement(false, 0.0, 1.0, base, period, 0.0, base).unwrap();
        assert!((step_ms - 480.0).abs() < 1e-9);
        // A note length rewinds the accumulator, and the announcement follows
        let (_, step_ms) = next_step_announcement(
            false,
            next_accumulator_after_step(0.0, Some(0.25)),
            1.0,
            base,
            period,
            0.0,
            base,
        )
        .unwrap();
        assert!((step_ms - 120.0).abs() < 1e-9);
    }

    #[test]
    fn next_accumulator_after_step_applies_the_note_length_rewind() {
        // Historical behavior (no note lengths): the carry is the accumulator
        assert_eq!(next_accumulator_after_step(0.25, None), 0.25);
        // Note lengths: the played length rewinds the accumulator, keeping
        // the overshoot (an eighth note leaves 0.5 beat to the next step)
        assert_eq!(next_accumulator_after_step(0.25, Some(0.5)), 0.75);
        // A quarter note cancels the full step
        assert_eq!(next_accumulator_after_step(0.0, Some(1.0)), 0.0);
    }

    #[test]
    fn next_step_announcement_skips_the_one_shot_end() {
        // End of a one-shot sequence: no pixel is played next, no announcement
        let now = Instant::now();
        assert!(
            next_step_announcement(true, 0.0, 1.0, now, Duration::from_millis(40), 0.0, now)
                .is_none()
        );
    }

    #[test]
    fn relative_mapping_rescales_saturation_onto_the_bounds() {
        // min=40, max=90: the saturation range is compressed onto [40, 90]
        assert_eq!(saturation_to_velocity(0.0, 40, 90, true), 40);
        assert_eq!(saturation_to_velocity(255.0, 40, 90, true), 90);
        // Half saturation → halfway between the bounds
        assert_eq!(saturation_to_velocity(127.5, 40, 90, true), 65);
        // A nearly-gray pixel still lands inside the range
        assert_eq!(saturation_to_velocity(25.5, 40, 90, true), 45);
    }

    #[test]
    fn clamp_mapping_uses_the_full_range_then_clamps() {
        // min=40, max=90: native 1–127 mapping, values outside clamped
        // Weak saturation → below 40 → clamped to 40
        assert_eq!(saturation_to_velocity(0.0, 40, 90, false), 40);
        assert_eq!(saturation_to_velocity(25.5, 40, 90, false), 40); // ~14 → 40
                                                                     // In range → untouched
        assert_eq!(saturation_to_velocity(127.5, 40, 90, false), 64); // ~64
                                                                      // Strong saturation → above 90 → clamped to 90
        assert_eq!(saturation_to_velocity(255.0, 40, 90, false), 90);
        assert_eq!(saturation_to_velocity(229.5, 40, 90, false), 90); // ~114 → 90
    }

    #[test]
    fn no_range_enabled_uses_full_midi_range() {
        assert_eq!(
            rescale_into_range(0.0, &NoteRanges::new(&BOUNDS, &[false; 3])),
            0
        );
        assert_eq!(
            rescale_into_range(0.5, &NoteRanges::new(&BOUNDS, &[false; 3])),
            64
        );
        assert_eq!(
            rescale_into_range(1.0, &NoteRanges::new(&BOUNDS, &[false; 3])),
            127
        );
    }

    #[test]
    fn single_range_rises_gradually_from_low_to_high() {
        // Medium only [48, 71]: hue 0° -> 48, hue 360° -> 71, no jumps
        let toggles = [false, true, false];
        assert_eq!(
            rescale_into_range(0.0, &NoteRanges::new(&BOUNDS, &toggles)),
            48
        );
        assert_eq!(
            rescale_into_range(1.0, &NoteRanges::new(&BOUNDS, &toggles)),
            71
        );
        let notes: Vec<u8> = (0..=100)
            .map(|i| rescale_into_range(i as f32 / 100.0, &NoteRanges::new(&BOUNDS, &toggles)))
            .collect();
        for w in notes.windows(2) {
            let step = w[1] as i32 - w[0] as i32;
            assert!(step == 0 || step == 1, "expected a gradual rise, got {w:?}");
        }
    }

    #[test]
    fn two_ranges_skip_the_gap_and_stay_monotonic() {
        // Bass [21, 47] + treble [72, 108]: the sweep climbs the bass range
        // then the treble range, never landing in the 48–71 gap
        let toggles = [true, false, true];
        assert_eq!(
            rescale_into_range(0.0, &NoteRanges::new(&BOUNDS, &toggles)),
            21
        );
        assert_eq!(
            rescale_into_range(1.0, &NoteRanges::new(&BOUNDS, &toggles)),
            108
        );
        let notes: Vec<u8> = (0..=200)
            .map(|i| rescale_into_range(i as f32 / 200.0, &NoteRanges::new(&BOUNDS, &toggles)))
            .collect();
        for w in notes.windows(2) {
            assert!(w[1] >= w[0], "expected a monotonic rise, got {w:?}");
            assert!(
                !(48..=71).contains(&w[1]),
                "note {w:?} landed in the disabled gap"
            );
        }
    }

    #[test]
    fn overlapping_ranges_are_merged() {
        // Bass extended up to 60 overlaps the medium range: no note is
        // double-counted, the sweep stays continuous
        let bounds = [(21, 60), (48, 71), (72, 108)];
        let toggles = [true, true, false];
        assert_eq!(
            rescale_into_range(0.0, &NoteRanges::new(&bounds, &toggles)),
            21
        );
        assert_eq!(
            rescale_into_range(1.0, &NoteRanges::new(&bounds, &toggles)),
            71
        );
        assert_eq!(
            rescale_into_range(0.5, &NoteRanges::new(&bounds, &toggles)),
            46
        );
    }

    #[test]
    fn clamps_out_of_bounds_values() {
        let toggles = [true, false, false];
        assert_eq!(
            rescale_into_range(-1.0, &NoteRanges::new(&BOUNDS, &toggles)),
            21
        );
        assert_eq!(
            rescale_into_range(2.0, &NoteRanges::new(&BOUNDS, &toggles)),
            47
        );
    }

    /// A synth configured for a scale (used by the quantization tests).
    /// Every pitch the scale allows within the merged ranges, ascending — the
    /// brute-force reference the allocation-free `snap_to_scale` must agree
    /// with. Empty when the ranges are too narrow to hold a degree.
    fn allowed_pitches(synth: &Synth, bounds: &[(u8, u8); 3], toggles: &[bool; 3]) -> Vec<u8> {
        let intervals = &synth.config.scale.notes;
        let ranges = NoteRanges::new(bounds, toggles);
        const FULL: [(u8, u8); 1] = [(0, 127)];
        let scan: &[(u8, u8)] = if ranges.is_empty() {
            &FULL
        } else {
            ranges.get()
        };
        let mut out = Vec::new();
        for &(lo, hi) in scan {
            for note in lo..=hi {
                let rel = (note as i16 - synth.config.scale_root as i16).rem_euclid(12) as u8;
                if intervals.contains(&rel) {
                    out.push(note);
                }
            }
        }
        out
    }

    /// Snaps a note to the nearest pitch of an allowed set: the reference
    /// implementation of `snap_to_scale` (ties to the lower pitch, an empty
    /// set leaves the note alone).
    fn snap_to_allowed(note: u8, allowed: &[u8]) -> u8 {
        match allowed.binary_search(&note) {
            Ok(_) => note,
            Err(idx) => {
                let lower = if idx > 0 {
                    Some(allowed[idx - 1])
                } else {
                    None
                };
                let upper = allowed.get(idx).copied();
                match (lower, upper) {
                    (Some(lo), Some(hi)) => {
                        if note - lo <= hi - note {
                            lo
                        } else {
                            hi
                        }
                    }
                    (Some(lo), None) => lo,
                    (None, Some(hi)) => hi,
                    (None, None) => note,
                }
            }
        }
    }

    fn scaled_synth(scale: Scale, root: u8) -> Synth {
        let mut synth = Synth::new(1);
        synth.config.scale = scale.sanitized();
        synth.config.scale_root = root;
        synth
    }

    /// One of the built-in scales, by its legacy id.
    fn builtin(id: &str) -> Scale {
        crate::state::builtin_scale(id).expect("known built-in scale")
    }

    #[test]
    fn snaps_to_the_nearest_degree_of_the_scale() {
        // C major, no range filter: every note lands on a scale tone
        let synth = scaled_synth(builtin("major"), 0);
        let allowed = allowed_pitches(&synth, &BOUNDS, &[false; 3]);
        // C#4 (61) is equidistant between C4 (60) and D4 (62): tie → lower
        assert_eq!(snap_to_allowed(61, &allowed), 60);
        // F#4 (66): equidistant between F4 (65) and G4 (67) → lower
        assert_eq!(snap_to_allowed(66, &allowed), 65);
        // A4 (69) is a scale tone: unchanged
        assert_eq!(snap_to_allowed(69, &allowed), 69);
        // Below the lowest degree and above the highest: clamped to the
        // nearest allowed pitch
        assert_eq!(snap_to_allowed(0, &allowed), 0);
        assert_eq!(snap_to_allowed(127, &allowed), 127);
    }

    /// The allocation-free snap must land on the very same pitch as the
    /// brute-force allowed set, for every note, scale, tonic and range
    /// combination — the refactor that removed the per-pixel allocations must
    /// not move a single note.
    #[test]
    fn the_fast_snap_agrees_with_the_allowed_set_on_every_note() {
        let bound_sets = [
            BOUNDS,
            [(21, 47), (61, 61), (72, 108)],
            [(0, 127), (0, 127), (0, 127)],
            [(108, 21), (0, 0), (0, 0)], // inverted: sanitized on load
        ];
        let toggle_sets = [
            [false; 3],
            [true, false, false],
            [false, true, false],
            [false, false, true],
            [true, true, false],
            [true, true, true],
        ];
        let mut checked = 0;
        for scale_id in [
            "chromatic",
            "major",
            "naturalMinor",
            "minorPentatonic",
            "wholeTone",
            "locrian",
        ] {
            for root in [0u8, 2, 7, 9, 11] {
                let synth = scaled_synth(builtin(scale_id), root);
                for bounds in &bound_sets {
                    for toggles in &toggle_sets {
                        let allowed = allowed_pitches(&synth, bounds, toggles);
                        let ranges = NoteRanges::new(bounds, toggles);
                        for note in 0..=127u8 {
                            assert_eq!(
                                snap_to_scale(&synth.config, note, &ranges),
                                snap_to_allowed(note, &allowed),
                                "{scale_id} root {root} bounds {bounds:?} \
                                 toggles {toggles:?} note {note}"
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
        // 6 scales × 5 tonics × 4 range sets × 6 toggle sets × 128 notes
        assert!(checked > 90_000, "only {checked} combinations checked");
    }

    #[test]
    fn scale_respects_the_root_and_the_enabled_ranges() {
        // A minor pentatonic, bass range [21, 47] only: allowed pitches
        // are the A-minor-pentatonic tones within [21, 47]
        let synth = scaled_synth(builtin("minorPentatonic"), 9); // A
        let allowed = allowed_pitches(&synth, &BOUNDS, &[true, false, false]);
        assert!(!allowed.is_empty());
        for &n in &allowed {
            // In the bass range…
            assert!((21..=47).contains(&n));
            // …and a minor pentatonic degree from A
            let rel = (n as i16 - 9).rem_euclid(12);
            assert!([0, 3, 5, 7, 10].contains(&rel));
        }
        // Snap stays inside the range: D4 (62) can't reach the scale tones
        // above it (all disabled ranges), so it lands on the highest
        // allowed pitch below it — 45 (A2), B not being in the scale
        assert_eq!(snap_to_allowed(62, &allowed), 45);
    }

    #[test]
    fn narrow_range_without_any_degree_falls_back_to_the_raw_note() {
        // Medium range manually narrowed to [61, 61] (a single C#4):
        // no C-major degree in it, the snap must leave the note alone
        let bounds = [(21, 47), (61, 61), (72, 108)];
        let synth = scaled_synth(builtin("major"), 0);
        let allowed = allowed_pitches(&synth, &bounds, &[false, true, false]);
        assert!(allowed.is_empty());
        assert_eq!(snap_to_allowed(61, &allowed), 61);
    }

    #[test]
    fn quantized_sweep_rises_monotonically() {
        // Full hue sweep quantized to C major pentatonic: the pitch never
        // decreases as the hue rises (snapping to a sorted set is monotonic)
        let synth = scaled_synth(builtin("majorPentatonic"), 0);
        let notes: Vec<u8> = (0..=200)
            .map(|i| effective_note_for(&synth.config, i as f32 / 200.0, &BOUNDS, &[false; 3]))
            .collect();
        for w in notes.windows(2) {
            assert!(w[1] >= w[0], "expected a monotonic rise, got {w:?}");
        }
        // Every landed note is a degree of the scale
        for &n in &notes {
            assert!([0, 2, 4, 7, 9].contains(&(n % 12)));
        }
    }

    #[test]
    fn chromatic_scale_leaves_the_rescaled_note_untouched() {
        // The default must reproduce the historical behavior exactly
        let synth = scaled_synth(builtin("chromatic"), 0);
        let toggles = [false, true, false];
        for i in 0..=100 {
            let normalized = i as f32 / 100.0;
            assert_eq!(
                effective_note_for(&synth.config, normalized, &BOUNDS, &toggles),
                rescale_into_range(normalized, &NoteRanges::new(&BOUNDS, &toggles)),
            );
        }
    }

    /// A pixel with no colour at all (grey, black, white) has no hue: it must
    /// not fall back on red (hue 0), which made a grayscale image repeat the
    /// lowest note forever. It plays the middle of the circle, i.e. the middle
    /// of the tessitura.
    #[test]
    fn an_achromatic_pixel_plays_the_middle_of_the_range() {
        assert_eq!(pixel_hue(128, 128, 128), None);
        assert_eq!(pixel_hue(0, 0, 0), None);
        assert_eq!(pixel_hue(255, 255, 255), None);
        // A coloured pixel still has its hue
        assert_eq!(pixel_hue(255, 0, 0), Some(0.0));

        let synth = scaled_synth(builtin("major"), 0);
        let toggles = [false; 3];
        // Grey = the middle of the hue circle, whatever the hue shift
        assert_eq!(
            mono_note_for(&synth.config, None, &BOUNDS, &toggles),
            mono_note_for(&synth.config, Some(ACHROMATIC_HUE), &BOUNDS, &toggles)
        );
        // ...which sits in the middle of the tessitura, far above the lowest
        // note a grayscale image used to repeat
        let grey = mono_note_for(&synth.config, None, &BOUNDS, &toggles);
        let lowest = mono_note_for(&synth.config, Some(0.0), &BOUNDS, &toggles);
        assert!(grey > lowest + 24, "grey {grey} vs lowest {lowest}");
        assert!((56..=72).contains(&grey), "grey landed on {grey}");

        // The raw note reported for the UI is the middle one too
        assert_eq!(
            hue_to_midi_note(shifted_hue_degrees(&synth.config, None)),
            64
        );
    }

    /// The relative velocity mapping must never produce the inaudible velocity
    /// 1, which the default window (0–127) gave to every desaturated pixel.
    #[test]
    fn the_relative_mapping_stays_audible() {
        // Default window, fully desaturated pixel: the floor applies
        assert_eq!(
            saturation_to_velocity(0.0, 0, 127, true),
            RELATIVE_VELOCITY_FLOOR
        );
        // A minimum the user raised still wins
        assert_eq!(saturation_to_velocity(0.0, 40, 127, true), 40);
        // So does a ceiling the user lowered below the floor
        assert_eq!(saturation_to_velocity(255.0, 0, 4, true), 4);
        assert_eq!(saturation_to_velocity(0.0, 0, 4, true), 4);
        // The clamp mode keeps its historical full-range mapping
        assert_eq!(saturation_to_velocity(0.0, 0, 127, false), 1);
        assert_eq!(saturation_to_velocity(255.0, 0, 127, false), 127);
    }

    /// Alpha: a fully transparent pixel is a rest, a partly transparent one
    /// plays more softly (its saturation fades with it).
    #[test]
    fn a_transparent_pixel_is_a_rest_and_fades_the_velocity() {
        let config = SynthConfig::default();
        // Opaque and coloured: plays at full velocity
        let full = pixel_velocity(255, 0, 0, 255, &config, 100);
        // Half transparent: the half saturation lands in the middle of the range
        let half = pixel_velocity(255, 0, 0, 128, &config, 100);
        // Fully transparent: silenced by `is_silent`, and its velocity is the floor
        let gone = pixel_velocity(255, 0, 0, 0, &config, 100);
        assert_eq!(full, 127);
        assert!(
            half < full && half > gone,
            "{half} between {gone} and {full}"
        );
        assert_eq!(gone, RELATIVE_VELOCITY_FLOOR);

        assert!(!is_silent(false, 255, &config));
        assert!(!is_silent(false, 1, &config));
        assert!(is_silent(false, 0, &config));
        assert!(is_silent(true, 255, &config));
    }

    #[test]
    fn hue_sectors_start_on_the_tonic_and_follow_the_scale() {
        let synth = scaled_synth(builtin("major"), 0);
        let sectors = HueSectors::new(&synth.config.scale, synth.config.scale_root);
        let sectors = sectors.as_slice();
        assert_eq!(sectors.len(), 7);
        let classes: Vec<u8> = sectors.iter().map(|s| s.pitch_class).collect();
        assert_eq!(classes, vec![0, 2, 4, 5, 7, 9, 11]);
        assert!(sectors[0].start.abs() < 1e-9);
        assert!((sectors[0].end - 360.0 / 7.0).abs() < 1e-9);
        assert!((sectors[6].end - 360.0).abs() < 1e-9);

        // Every sector's centre plays its own degree.
        let mut synth = scaled_synth(builtin("major"), 0);
        synth.config.note_mapping = NoteMapping::SectorsAscending;
        for sector in sectors {
            let hue = ((sector.start + sector.end) / 2.0) as f32;
            let note = mono_note_for(&synth.config, Some(hue), &BOUNDS, &[false; 3]);
            assert_eq!(note % 12, sector.pitch_class, "sector centre {hue}°");
        }

        // A non-C tonic moves sector 0 to that pitch class.
        let synth = scaled_synth(builtin("major"), 9);
        let sectors = HueSectors::new(&synth.config.scale, synth.config.scale_root);
        let classes: Vec<u8> = sectors.as_slice().iter().map(|s| s.pitch_class).collect();
        assert_eq!(classes, vec![9, 11, 1, 2, 4, 6, 8]);
    }

    #[test]
    fn chromatic_sector_zero_plays_only_c_octaves_ascending() {
        let mut synth = scaled_synth(builtin("chromatic"), 0);
        synth.config.note_mapping = NoteMapping::SectorsAscending;
        let toggles = [false; 3];

        // 12 sectors of 30°; sector 0 only plays C, from the lowest to the
        // highest octave as the hue rises.
        for i in 0..=299 {
            let hue = i as f32 / 10.0;
            let note = mono_note_for(&synth.config, Some(hue), &BOUNDS, &toggles);
            assert_eq!(note % 12, 0, "hue {hue} must stay on C");
        }
        assert_eq!(
            mono_note_for(&synth.config, Some(0.0), &BOUNDS, &toggles),
            0
        );
        assert_eq!(
            mono_note_for(&synth.config, Some(15.0), &BOUNDS, &toggles),
            60
        );
        assert_eq!(
            mono_note_for(&synth.config, Some(29.9), &BOUNDS, &toggles),
            120
        );

        // Octaves are monotonic inside the sector.
        let notes: Vec<u8> = (0..=299)
            .map(|i| mono_note_for(&synth.config, Some(i as f32 / 10.0), &BOUNDS, &toggles))
            .collect();
        for pair in notes.windows(2) {
            assert!(pair[1] >= pair[0], "octaves must ascend: {pair:?}");
        }
    }

    #[test]
    fn sector_mapping_descending_reverses_the_octaves() {
        let mut synth = scaled_synth(builtin("chromatic"), 0);
        synth.config.note_mapping = NoteMapping::SectorsDescending;
        let toggles = [false; 3];

        assert_eq!(
            mono_note_for(&synth.config, Some(0.0), &BOUNDS, &toggles),
            120
        );
        assert_eq!(
            mono_note_for(&synth.config, Some(15.0), &BOUNDS, &toggles),
            60
        );
        assert_eq!(
            mono_note_for(&synth.config, Some(29.9), &BOUNDS, &toggles),
            0
        );
    }

    #[test]
    fn sector_mapping_handles_a_single_or_absent_occurrence() {
        // Only C2 (24) is allowed: C has K = 1 (direction has no effect),
        // every other class has K = 0 and falls back to the linear mapping.
        let bounds = [(24, 24), (0, 0), (0, 0)];
        let toggles = [true, false, false];
        let mut synth = scaled_synth(builtin("chromatic"), 0);
        synth.config.note_mapping = NoteMapping::SectorsAscending;
        assert_eq!(
            mono_note_for(&synth.config, Some(0.0), &bounds, &toggles),
            24
        );
        assert_eq!(
            mono_note_for(&synth.config, Some(29.9), &bounds, &toggles),
            24
        );
        synth.config.note_mapping = NoteMapping::SectorsDescending;
        assert_eq!(
            mono_note_for(&synth.config, Some(0.0), &bounds, &toggles),
            24
        );
        assert_eq!(
            mono_note_for(&synth.config, Some(29.9), &bounds, &toggles),
            24
        );

        // 45° is in the C# sector, absent from the range: same result as the
        // linear mapping for that hue (the nearest allowed pitch).
        synth.config.note_mapping = NoteMapping::SectorsAscending;
        assert_eq!(
            mono_note_for(&synth.config, Some(45.0), &bounds, &toggles),
            effective_note_for(&synth.config, 45.0 / 360.0, &bounds, &toggles),
        );
    }

    #[test]
    fn hue_360_folds_back_to_zero_and_hue_shift_moves_sectors() {
        let mut synth = scaled_synth(builtin("chromatic"), 0);
        synth.config.note_mapping = NoteMapping::SectorsAscending;
        let toggles = [false; 3];
        assert_eq!(
            mono_note_for(&synth.config, Some(360.0), &BOUNDS, &toggles),
            mono_note_for(&synth.config, Some(0.0), &BOUNDS, &toggles),
        );

        // A 30° shift moves a red pixel into the C# sector.
        synth.config.hue_shift = 30;
        assert_eq!(
            mono_note_for(&synth.config, Some(0.0), &BOUNDS, &toggles) % 12,
            1
        );
    }

    #[test]
    fn linear_mapping_is_the_default_and_unchanged() {
        let synth = scaled_synth(builtin("major"), 0);
        assert_eq!(synth.config.note_mapping, NoteMapping::Linear);
        let toggles = [true, false, true];
        for hue in [0.0, 15.0, 180.0, 359.0] {
            assert_eq!(
                mono_note_for(&synth.config, Some(hue), &BOUNDS, &toggles),
                effective_note_for(&synth.config, hue / 360.0, &BOUNDS, &toggles),
            );
        }
    }

    #[test]
    fn sector_notes_stay_in_the_range_and_the_scale() {
        let mut synth = scaled_synth(builtin("major"), 9);
        synth.config.note_mapping = NoteMapping::SectorsAscending;
        let toggles = [true, false, false]; // bass only: 21–47
        for i in 0..360 {
            let note = mono_note_for(&synth.config, Some(i as f32), &BOUNDS, &toggles);
            assert!((21..=47).contains(&note), "out of range: {note}");
            let rel = (note as i16 - 9).rem_euclid(12) as u8;
            assert!(
                [0, 2, 4, 5, 7, 9, 11].contains(&rel),
                "not in A major: {note}"
            );
        }
    }

    #[test]
    fn sorted_reading_merges_zones_by_absolute_position() {
        // Zone B (bottom row) drawn first, zone A (top row) second
        let zones = [
            Zone::from_rect(0, 1, 1, 3, 1), // row 1, cols 1–3
            Zone::from_rect(1, 2, 0, 2, 1), // row 0, cols 2–3
        ];
        let (width, height) = (8usize, 2usize);

        // Zone-by-zone: B entirely, then A
        let per_zone =
            build_pixel_sequence(&zones, width, height, ReadingDirection::LeftToRight, false);
        assert_eq!(per_zone, vec![9, 10, 11, 2, 3]);

        // Sorted: one left→right sweep, row 0 first
        let sorted =
            build_pixel_sequence(&zones, width, height, ReadingDirection::LeftToRight, true);
        assert_eq!(sorted, vec![2, 3, 9, 10, 11]);

        // Right→left: rows ascending, columns descending
        let sorted_rtl =
            build_pixel_sequence(&zones, width, height, ReadingDirection::RightToLeft, true);
        assert_eq!(sorted_rtl, vec![3, 2, 11, 10, 9]);

        // Top→bottom: each column ascending, within a column top→bottom
        let sorted_ttb =
            build_pixel_sequence(&zones, width, height, ReadingDirection::TopToBottom, true);
        assert_eq!(sorted_ttb, vec![9, 2, 10, 3, 11]);
    }

    #[test]
    fn build_pixel_sequence_spiral_per_zone() {
        // A 3×3 zone: clockwise spiral from the top-left, then the same
        // zone counterclockwise (first step downward)
        let zones = [Zone::from_rect(0, 0, 0, 3, 3)];
        let (width, height) = (3usize, 3usize);

        // Clockwise: top row →, right column ↓, bottom row ←, left column ↑, center
        let cw = build_pixel_sequence(&zones, width, height, ReadingDirection::Spiral, false);
        assert_eq!(cw, vec![0, 1, 2, 5, 8, 7, 6, 3, 4]);

        // Counterclockwise: left column ↓, bottom row →, right column ↑, top row ←, center
        let ccw = build_pixel_sequence(
            &zones,
            width,
            height,
            ReadingDirection::SpiralReverse,
            false,
        );
        assert_eq!(ccw, vec![0, 3, 6, 7, 8, 5, 2, 1, 4]);

        // Degenerate rectangles: a single row and a single column walk
        // each pixel exactly once, no duplicates
        let row = [Zone::from_rect(0, 1, 1, 5, 1)];
        assert_eq!(
            build_pixel_sequence(&row, 8, 4, ReadingDirection::Spiral, false),
            vec![9, 10, 11, 12, 13]
        );
        assert_eq!(
            build_pixel_sequence(&row, 8, 4, ReadingDirection::SpiralReverse, false),
            vec![9, 10, 11, 12, 13]
        );
        let col = [Zone::from_rect(0, 2, 0, 1, 4)];
        assert_eq!(
            build_pixel_sequence(&col, 8, 4, ReadingDirection::Spiral, false),
            vec![2, 10, 18, 26]
        );
        assert_eq!(
            build_pixel_sequence(&col, 8, 4, ReadingDirection::SpiralReverse, false),
            vec![2, 10, 18, 26]
        );

        // Zone by zone: the first zone's spiral entirely, then the second's
        let zones = [
            Zone::from_rect(0, 0, 0, 2, 2),
            Zone::from_rect(1, 3, 0, 2, 2),
        ];
        let per_zone = build_pixel_sequence(&zones, 5, 2, ReadingDirection::Spiral, false);
        assert_eq!(per_zone, vec![0, 1, 6, 5, 3, 4, 9, 8]);
    }

    #[test]
    fn build_pixel_sequence_spiral_sorted_is_global_over_the_selection() {
        // Two disjoint zones in the same bounding box: the sorted spiral
        // walks the box's spiral keeping only the selected pixels
        let zones = [
            Zone::from_rect(0, 0, 0, 1, 3), // left column
            Zone::from_rect(1, 2, 0, 1, 3), // right column
        ];
        let (width, height) = (3usize, 3usize);

        // Clockwise bounding-box spiral: 0,1,2,5,8,7,6,3,4 — with column 1
        // unselected, only the two selected columns remain, in spiral order
        let sorted = build_pixel_sequence(&zones, width, height, ReadingDirection::Spiral, true);
        assert_eq!(sorted, vec![0, 2, 5, 8, 6, 3]);

        // Counterclockwise: 0,3,6,7,8,5,2,1,4 filtered the same way
        let sorted_ccw =
            build_pixel_sequence(&zones, width, height, ReadingDirection::SpiralReverse, true);
        assert_eq!(sorted_ccw, vec![0, 3, 6, 8, 5, 2]);

        // Overlapping zones: each selected pixel appears exactly once
        // (deduplicated), unlike the linear directions which replay it
        let overlap = [
            Zone::from_rect(0, 0, 0, 2, 2),
            Zone::from_rect(1, 1, 0, 1, 2),
        ];
        let sorted_overlap =
            build_pixel_sequence(&overlap, width, height, ReadingDirection::Spiral, true);
        assert_eq!(sorted_overlap, vec![0, 1, 4, 3]);
    }

    #[test]
    fn remapped_cursor_keeps_the_playhead_pixel_across_sort_toggle() {
        // Two zones, one pixel each; playing the first zone's pixel
        let zones = [
            Zone::from_rect(0, 5, 0, 1, 1),
            Zone::from_rect(1, 1, 0, 1, 1),
        ];
        let synth = Synth::new(1); // cursor 0
        let (width, height) = (8usize, 1usize);

        // Playhead on pixel 5 (index 0 of the per-zone sequence)
        // Toggling sorted on: pixel 5 becomes index 1 of the new sequence
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones,
            false,
            true,
            ReadingDirection::LeftToRight,
            ReadingDirection::LeftToRight,
            width,
            height,
        );
        assert_eq!(cursor, 1);

        // Toggling back off: the playhead returns to index 0
        let mut synth = synth;
        synth.playback.cursor = 1;
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones,
            true,
            false,
            ReadingDirection::LeftToRight,
            ReadingDirection::LeftToRight,
            width,
            height,
        );
        assert_eq!(cursor, 0);
    }

    #[test]
    fn remapped_cursor_keeps_the_playhead_pixel_across_direction_change() {
        // One full row zone, sorted reading; the playhead is on the
        // sequence's last pixel in left→right order
        let zones = [Zone::from_rect(0, 0, 0, 4, 1)];
        let mut synth = Synth::new(1);
        synth.playback.cursor = 3;
        let (width, height) = (4usize, 2usize);

        // Same pixel (3) becomes index 0 when reading right→left
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones,
            true,
            true,
            ReadingDirection::LeftToRight,
            ReadingDirection::RightToLeft,
            width,
            height,
        );
        assert_eq!(cursor, 0);

        // And it is the last-but-one index when reading top→bottom of a
        // 2-row selection
        let zones = [Zone::from_rect(0, 0, 0, 2, 2)];
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones,
            true,
            true,
            ReadingDirection::LeftToRight,
            ReadingDirection::TopToBottom,
            width,
            height,
        );
        assert_eq!(cursor, 3);
    }

    #[test]
    fn remapped_cursor_continues_on_the_next_surviving_pixel() {
        // A full row selected, playhead on its third pixel (pixel 2)
        let zones = [Zone::from_rect(0, 0, 0, 5, 1)];
        let mut synth = Synth::new(1);
        synth.playback.cursor = 2;
        let (width, height) = (5usize, 2usize);

        // The playhead's pixel is deselected: the two runs flanking it
        // remain — the reading continues on the next one in reading
        // order (pixel 3, index 2 of the new per-zone sequence)
        let zones_after = [
            Zone::from_rect(0, 0, 0, 2, 1),
            Zone::from_rect(0, 3, 0, 2, 1),
        ];
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones_after,
            false,
            false,
            ReadingDirection::LeftToRight,
            ReadingDirection::LeftToRight,
            width,
            height,
        );
        assert_eq!(cursor, 2);
    }

    #[test]
    fn remapped_cursor_wraps_when_nothing_survives_after_the_playhead() {
        // Playhead on the sequence's last pixel, which is deselected:
        // nothing survives after it, the walk wraps around and lands on
        // the first still-selected pixel (pixel 0, index 0)
        let zones = [Zone::from_rect(0, 0, 0, 4, 1)];
        let mut synth = Synth::new(1);
        synth.playback.cursor = 3;
        let (width, height) = (4usize, 2usize);

        let zones_after = [Zone::from_rect(0, 0, 0, 3, 1)];
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones_after,
            false,
            false,
            ReadingDirection::LeftToRight,
            ReadingDirection::LeftToRight,
            width,
            height,
        );
        assert_eq!(cursor, 0);
    }

    #[test]
    fn remapped_cursor_restarts_when_nothing_of_the_old_selection_survives() {
        // The whole old selection is replaced by a new zone elsewhere: no
        // old pixel survives, the new reading starts at its beginning
        let zones = [Zone::from_rect(0, 0, 0, 2, 1)];
        let mut synth = Synth::new(1);
        synth.playback.cursor = 1;
        let (width, height) = (4usize, 2usize);

        let zones_after = [Zone::from_rect(0, 2, 1, 2, 1)];
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones_after,
            false,
            false,
            ReadingDirection::LeftToRight,
            ReadingDirection::LeftToRight,
            width,
            height,
        );
        assert_eq!(cursor, 0);
    }

    #[test]
    fn remapped_cursor_follows_the_travel_direction_backwards() {
        // Back-and-forth, playhead travelling backwards: when its pixel is
        // deselected, the continuation is the previous pixel of the
        // sequence (the next one in the travel direction), not the next
        // one in reading order — here pixel 1 (index 1), never pixel 3
        // (index 2)
        let zones = [Zone::from_rect(0, 0, 0, 4, 1)];
        let mut synth = Synth::new(1);
        synth.playback.cursor = 2;
        synth.playback.play_forward = false;
        let (width, height) = (4usize, 2usize);

        let zones_after = [
            Zone::from_rect(0, 0, 0, 2, 1),
            Zone::from_rect(0, 3, 0, 1, 1),
        ];
        let cursor = remapped_cursor(
            &synth,
            &zones,
            &zones_after,
            false,
            false,
            ReadingDirection::LeftToRight,
            ReadingDirection::LeftToRight,
            width,
            height,
        );
        assert_eq!(cursor, 1);
    }

    // --- MIDI clock sync ---

    #[test]
    fn measured_bpm_converts_the_pulse_period() {
        // 24 ppqn: the pulse period is the beat duration divided by 24
        let clock = ClockState::default();
        // 120 BPM → beat 500 ms → pulse 20 833 333 ns
        clock.period_ns.store(20_833_333, Ordering::Relaxed);
        assert_eq!(measured_bpm(&clock), 120);
        // 20 BPM → beat 3 s → pulse 125 000 000 ns (the metronome's floor)
        clock.period_ns.store(125_000_000, Ordering::Relaxed);
        assert_eq!(measured_bpm(&clock), 20);
        // 300 BPM → beat 200 ms → pulse 8 333 333 ns (the ceiling)
        clock.period_ns.store(8_333_333, Ordering::Relaxed);
        assert_eq!(measured_bpm(&clock), 300);
        // Out-of-range clocks are clamped into the metronome's BPM range
        clock.period_ns.store(1_000_000_000, Ordering::Relaxed);
        assert_eq!(measured_bpm(&clock), 20);
        clock.period_ns.store(1_000_000, Ordering::Relaxed);
        assert_eq!(measured_bpm(&clock), 300);
        // No measurable interval yet: unknown
        clock.period_ns.store(0, Ordering::Relaxed);
        assert_eq!(measured_bpm(&clock), 0);
    }

    #[test]
    fn register_pulse_counts_and_smooths_the_interval() {
        let clock = ClockState::default();
        const P120: u64 = 20_833_333; // pulse period at 120 BPM

        // First pulse: counted, no interval measured yet
        register_pulse(&clock, 1_000_000_000);
        assert_eq!(clock.pulses.load(Ordering::Relaxed), 1);
        assert_eq!(clock.period_ns.load(Ordering::Relaxed), 0);

        // Second pulse: the observed interval seeds the average
        register_pulse(&clock, 1_000_000_000 + P120);
        assert_eq!(clock.pulses.load(Ordering::Relaxed), 2);
        assert_eq!(clock.period_ns.load(Ordering::Relaxed), P120);

        // A jittered pulse only shifts the average a quarter of the way
        register_pulse(&clock, 1_000_000_000 + 2 * P120 + 5_000_000);
        let smoothed = clock.period_ns.load(Ordering::Relaxed);
        assert!(smoothed > P120 && smoothed < P120 + 5_000_000);
        // ...and it converges back towards the steady period
        register_pulse(&clock, 1_000_000_000 + 3 * P120 + 5_000_000);
        register_pulse(&clock, 1_000_000_000 + 4 * P120 + 5_000_000);
        let converged = clock.period_ns.load(Ordering::Relaxed);
        assert!(converged < smoothed);

        // Implausible intervals (port glitches) are ignored, not counted
        // into the average
        let before = clock.period_ns.load(Ordering::Relaxed);
        register_pulse(&clock, 1_000_000_000 + 5 * P120 + 5_000_000 + 9_000_000_000);
        assert_eq!(clock.period_ns.load(Ordering::Relaxed), before);
        // ...but the pulse itself is still counted
        assert_eq!(clock.pulses.load(Ordering::Relaxed), 6);
    }

    #[test]
    fn clock_stop_marks_the_clock_stopped_and_a_pulse_clears_it() {
        let state = MetronomeState::default();
        state.apply_clock_mode(ClockMode::Auto, None);

        on_clock_stop(&state, "port");
        assert!(state.clock.stopped.load(Ordering::Relaxed));

        // A pulse means the sender streams again
        on_clock_pulse(&state, "port");
        assert!(!state.clock.stopped.load(Ordering::Relaxed));

        // So does a Start/Continue message
        on_clock_stop(&state, "port");
        on_clock_start(&state, "port");
        assert!(!state.clock.stopped.load(Ordering::Relaxed));
        // Start also re-anchors the grid on the next pulse
        assert!(state.clock.started.load(Ordering::Relaxed));
    }

    #[test]
    fn clock_messages_are_ignored_in_off_and_master_modes() {
        let state = MetronomeState::default();

        // Off: incoming clocks are ignored entirely
        state.apply_clock_mode(ClockMode::Off, None);
        on_clock_pulse(&state, "port");
        on_clock_start(&state, "port");
        on_clock_stop(&state, "port");
        assert_eq!(state.clock.pulses.load(Ordering::Relaxed), 0);
        assert!(!state.clock.started.load(Ordering::Relaxed));
        assert!(!state.clock.stopped.load(Ordering::Relaxed));

        // Master: same — our own broadcast must never loop back into
        // the sync state through a device set to thru
        state.apply_clock_mode(ClockMode::Master, None);
        on_clock_pulse(&state, "port");
        on_clock_stop(&state, "port");
        assert_eq!(state.clock.pulses.load(Ordering::Relaxed), 0);
        assert!(!state.clock.stopped.load(Ordering::Relaxed));
    }

    #[test]
    fn input_mode_accepts_only_the_selected_source() {
        let state = MetronomeState::default();
        state.apply_clock_mode(ClockMode::Input, Some("Wysiwyl".to_string()));

        // Another port's clock is ignored
        on_clock_pulse(&state, "other port");
        on_clock_stop(&state, "other port");
        assert_eq!(state.clock.pulses.load(Ordering::Relaxed), 0);
        assert!(!state.clock.stopped.load(Ordering::Relaxed));

        // The selected port's is followed
        on_clock_pulse(&state, "Wysiwyl");
        assert_eq!(state.clock.pulses.load(Ordering::Relaxed), 1);
        on_clock_stop(&state, "Wysiwyl");
        assert!(state.clock.stopped.load(Ordering::Relaxed));
    }

    #[test]
    fn clock_mode_round_trips_through_the_atomic() {
        let state = MetronomeState::default();
        assert_eq!(state.clock_mode(), ClockMode::Auto);
        state.apply_clock_mode(ClockMode::Master, None);
        assert_eq!(state.clock_mode(), ClockMode::Master);
        assert_eq!(state.clock_source(), None);
        state.apply_clock_mode(ClockMode::Input, Some("in".to_string()));
        assert_eq!(state.clock_mode(), ClockMode::Input);
        assert_eq!(state.clock_source().as_deref(), Some("in"));
    }

    // --- Exact-zone-model sequence tests ---

    #[test]
    fn reading_order_follows_creation_order_not_geometry() {
        // The first-created zone sits BELOW the second one: the
        // per-zone reading follows the creation order, not the rows
        let lower_first = Zone::from_rect(0, 0, 2, 2, 1); // row 2
        let upper_second = Zone::from_rect(1, 0, 0, 2, 1); // row 0
        let seq = build_pixel_sequence(
            &[lower_first, upper_second],
            4,
            3,
            ReadingDirection::LeftToRight,
            false,
        );
        // lower_first entirely (row 2), then upper_second (row 0)
        assert_eq!(seq, vec![8, 9, 0, 1]);
    }

    #[test]
    fn vertical_directions_read_an_exact_shape_column_by_column() {
        // An L-shape: rows 0-1 cols 0-1, plus row 1 col 2 — built as one
        // connected zone from raw cells (the lasso pipeline's output)
        let cells = [(0, 0), (1, 0), (0, 1), (1, 1), (2, 1)];
        let lshape = Zone::from_cells(0, &cells);
        assert_eq!(lshape.pixel_count(), 5);

        let (width, height) = (4usize, 2usize);
        // Top→bottom: column 0 (rows 0,1), column 1 (rows 0,1), column 2 (row 1)
        let ttb = build_pixel_sequence(
            std::slice::from_ref(&lshape),
            width,
            height,
            ReadingDirection::TopToBottom,
            false,
        );
        assert_eq!(ttb, vec![0, 4, 1, 5, 6]);

        // Bottom→top: same columns, rows descending
        let btt = build_pixel_sequence(
            std::slice::from_ref(&lshape),
            width,
            height,
            ReadingDirection::BottomToTop,
            false,
        );
        assert_eq!(btt, vec![4, 0, 5, 1, 6]);

        // Right→left: rows ascending, columns descending
        let rtl = build_pixel_sequence(
            &[lshape],
            width,
            height,
            ReadingDirection::RightToLeft,
            false,
        );
        assert_eq!(rtl, vec![1, 0, 6, 5, 4]);
    }

    #[test]
    fn spiral_per_component_filters_to_the_exact_cells() {
        // An L-shape in a 3x3 box: the spiral walks the component's
        // bounding box but keeps only the selected cells
        let cells = [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1)];
        let lshape = Zone::from_cells(0, &cells); // 2x2 block + (2,0)
        let cw = build_pixel_sequence(&[lshape], 3, 2, ReadingDirection::Spiral, false);
        // Clockwise spiral over rows 0-1 x cols 0-2: 0,1,2 then col 2
        // down (5 = (2,1), unselected → filtered) then bottom row back
        // (4, 3). Selected cells only: 0,1,2,4,3
        assert_eq!(cw, vec![0, 1, 2, 4, 3]);
    }

    #[test]
    fn zones_clipped_outside_the_image_are_skipped() {
        // Defensive clip: a zone entirely beyond the right edge
        let out_of_bounds = Zone::from_rect(0, 10, 0, 4, 4); // cols 10-13 on a 8-wide grid
        let seq =
            build_pixel_sequence(&[out_of_bounds], 8, 4, ReadingDirection::LeftToRight, false);
        assert!(seq.is_empty());
    }

    // --- Master-tempo quantize ---

    #[test]
    fn ratio_cycle_matches_the_ui_fractions() {
        // 1/2, 2/3, 3/4, 1, 4/3, 3/2, 2 (0.66/1.33 are their decimals)
        let cases = [
            (0.5, 2),
            (0.66, 3),
            (0.75, 4),
            (1.0, 1),
            (1.33, 3),
            (1.5, 2),
            (2.0, 1),
        ];
        for (ratio, cycle) in cases {
            assert_eq!(ratio_cycle_beats(ratio), cycle, "ratio {ratio}");
        }
        // An arbitrary ratio with no small cycle falls back to 1
        assert_eq!(ratio_cycle_beats(0.7), 1);
    }

    #[test]
    fn quantize_period_rounds_the_bar_up_to_the_ratio_cycle() {
        // 4/4 (bar = 48 wakes): cycle 1/2/4 divide the bar, cycle 3 rounds the
        // bar up to 6 beats (72 wakes)
        assert_eq!(quantize_period_wakes(1.0, TimeSignature::FourFour), 48);
        assert_eq!(quantize_period_wakes(0.5, TimeSignature::FourFour), 48);
        assert_eq!(quantize_period_wakes(0.75, TimeSignature::FourFour), 48);
        assert_eq!(quantize_period_wakes(2.0, TimeSignature::FourFour), 48);
        assert_eq!(
            quantize_period_wakes(2.0 / 3.0, TimeSignature::FourFour),
            72
        );
        assert_eq!(
            quantize_period_wakes(4.0 / 3.0, TimeSignature::FourFour),
            72
        );
        // 3/4 (bar = 36 wakes): a 2/3 cycle already divides the bar
        assert_eq!(quantize_period_wakes(1.0, TimeSignature::ThreeFour), 36);
        assert_eq!(
            quantize_period_wakes(2.0 / 3.0, TimeSignature::ThreeFour),
            36
        );
        // 7/8 (bar = 7 × 6 = 42 wakes): a whole number of beats needs 48
        assert_eq!(quantize_period_wakes(1.0, TimeSignature::SevenEight), 48);
        // 6/8 (bar = 6 × 6 = 36 wakes)
        assert_eq!(quantize_period_wakes(1.0, TimeSignature::SixEight), 36);
    }

    #[test]
    fn quantized_ratio_snaps_to_the_period_fraction() {
        // Period 72 wakes (6 beats): the approximate UI decimals are snapped
        // to the exact fraction dividing it: 0.66 → 4/6 = 2/3, 1.33 → 8/6.
        assert!((quantized_ratio(0.66, 72) - 2.0 / 3.0).abs() < 1e-12);
        assert!((quantized_ratio(1.33, 72) - 4.0 / 3.0).abs() < 1e-12);
        // Exact ratios dividing the period are returned unchanged.
        for (ratio, period) in [
            (0.5, 48u64),
            (0.75, 48),
            (1.0, 48),
            (2.0, 48),
            (1.5, 48),
            (2.0 / 3.0, 72),
            (4.0 / 3.0, 72),
        ] {
            assert!(
                (quantized_ratio(ratio, period) - ratio).abs() < 1e-12,
                "ratio {ratio}"
            );
        }
        // A hand-edited ratio with no small cycle still snaps to n / period.
        // 0.7 with a 48-wake period → n = round(2.8) = 3 → 3/4.
        assert!((quantized_ratio(0.7, 48) - 0.75).abs() < 1e-12);
    }

    /// Runs the step accumulator of one synth over `wakes` master wakes from a
    /// step fired at wake 0, returning the wake of every step. Mirrors
    /// `tick_synth`: the quantize only snaps the step rate, it never forces a
    /// step on a boundary.
    fn simulate_quantized(
        ratio: f64,
        length: Option<f64>,
        signature: TimeSignature,
        wakes: u64,
    ) -> Vec<u64> {
        let period = quantize_period_wakes(ratio, signature);
        let step_ratio = quantized_ratio(ratio, period);
        let mut acc = match length {
            Some(beats) => 1.0 - beats,
            None => 0.0,
        };
        let mut steps = vec![0u64];
        for wake in 1..wakes {
            if let Some(carry) = wake_fires(&mut acc, step_ratio) {
                if let Some(beats) = length {
                    acc = 1.0 - beats + carry;
                }
                steps.push(wake);
            }
        }
        steps
    }

    /// A synth launched on a boundary (its launch gate resets the accumulator
    /// there) keeps landing on every later boundary, whatever its ratio: the
    /// snapped rate divides the period into a whole number of steps.
    #[test]
    fn quantize_snaps_the_step_rate_onto_the_period() {
        for &ratio in &crate::state::TEMPO_RATIOS {
            let period = quantize_period_wakes(ratio, TimeSignature::FourFour);
            let steps = simulate_quantized(ratio, None, TimeSignature::FourFour, 4 * period + 1);
            let mut boundary = 0;
            while boundary <= 3 * period {
                assert!(
                    steps.contains(&boundary),
                    "ratio {ratio}: no step on boundary {boundary}"
                );
                boundary += period;
            }
            let gaps: Vec<u64> = steps.windows(2).map(|w| w[1] - w[0]).collect();
            assert!(
                gaps.windows(2).all(|w| w[0] == w[1]),
                "ratio {ratio}: gaps not uniform, got {gaps:?}"
            );
        }
    }

    /// The quantize must never cut a note: the step follows the length the
    /// pixel asked for, even when it outlasts the quantize period. Ratio 1/2
    /// with a whole note is the case the forced boundary step used to halve
    /// (the note lasts two bars, the period is one).
    #[test]
    fn quantize_keeps_a_note_longer_than_the_period() {
        let period = quantize_period_wakes(0.5, TimeSignature::FourFour);
        assert_eq!(period, 48); // one bar
                                // A whole note at ratio 1/2: 4 synth beats = 8 master beats = 96 wakes
        let steps = simulate_quantized(0.5, Some(4.0), TimeSignature::FourFour, 4 * period + 1);
        assert_eq!(steps, vec![0, 96, 192]);
        // The bar boundary inside the note carries no step: it is not cut
        assert!(!steps.contains(&48));
        assert!(!steps.contains(&144));

        // A quarter note keeps the bar grid: one step per bar pair here
        let steps = simulate_quantized(0.5, Some(1.0), TimeSignature::FourFour, 3 * period + 1);
        assert_eq!(steps, vec![0, 24, 48, 72, 96, 120, 144]);
    }

    /// The manual step and the metronome tick must agree on a synth's step
    /// rate, or a note played by the step button would not last the same time as
    /// the same note played by the transport.
    #[test]
    fn the_manual_step_shares_the_tick_step_rate() {
        let config = |ratio: f64, quantize: bool| SynthConfig {
            tempo_ratio: ratio,
            quantize,
            ..SynthConfig::default()
        };
        // Quantize off: the plain ratio, whatever the signature
        for signature in [TimeSignature::FourFour, TimeSignature::SevenEight] {
            assert_eq!(
                step_ratio_for(&config(4.0 / 3.0, false), signature),
                4.0 / 3.0
            );
        }
        // Quantize on: the same snapped rate the tick accumulates
        for signature in [TimeSignature::FourFour, TimeSignature::ThreeFour] {
            let period = quantize_period_wakes(4.0 / 3.0, signature);
            assert_eq!(
                step_ratio_for(&config(4.0 / 3.0, true), signature),
                quantized_ratio(4.0 / 3.0, period)
            );
        }
        // The 4/3 rate divides a 72-wake period (6 beats) exactly
        assert!(
            (step_ratio_for(&config(4.0 / 3.0, true), TimeSignature::FourFour) - 4.0 / 3.0).abs()
                < 1e-12
        );
        // A hand-edited zero or NaN falls back to one beat per beat
        assert_eq!(
            step_ratio_for(&config(0.0, false), TimeSignature::FourFour),
            1.0
        );
        assert_eq!(
            step_ratio_for(&config(f64::NAN, true), TimeSignature::FourFour),
            1.0
        );
    }

    #[test]
    fn ratio_two_quantizes_on_the_bar_with_six_wake_steps() {
        // Ratio 2: two steps per beat = one every 6 wakes. The bar (48 wakes
        // in 4/4) is a whole number of steps, so the period is the bar and a
        // step lands on each boundary.
        assert_eq!(quantize_period_wakes(2.0, TimeSignature::FourFour), 48);
        assert!((quantized_ratio(2.0, 48) - 2.0).abs() < 1e-12);
        let steps = simulate_quantized(2.0, None, TimeSignature::FourFour, 97);
        for boundary in (0..=96).step_by(48) {
            assert!(steps.contains(&boundary), "no step on boundary {boundary}");
        }
        let gaps: Vec<u64> = steps.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.iter().all(|&gap| gap == 6), "gaps: {gaps:?}");
    }

    // --- Per-synth note offset ---

    /// Interval between two steps, in ns: `length` beats of the synth's own
    /// tempo at the given ratio (the interval `step_synth_once` leaves in the
    /// accumulator when note lengths are enabled).
    fn step_interval_ns(beat_ns: u64, length: f64, ratio: f64) -> f64 {
        beat_ns as f64 * length / ratio
    }

    #[test]
    fn note_offset_delay_is_a_share_of_the_actual_step() {
        let beat_ns = 500_000_000; // 120 BPM
                                   // 0 % is exactly no delay: the historical behavior
        assert_eq!(note_offset_delay(0, beat_ns, 1.0, 1.0), Duration::ZERO);
        // A share of one beat at ratio 1 (quarter-note steps)
        assert_eq!(
            note_offset_delay(10, beat_ns, 1.0, 1.0),
            Duration::from_millis(50)
        );
        assert_eq!(
            note_offset_delay(50, beat_ns, 1.0, 1.0),
            Duration::from_millis(250)
        );
        // Ratio 2 halves the synth's step, so the delay halves too
        assert_eq!(
            note_offset_delay(50, beat_ns, 2.0, 1.0),
            Duration::from_millis(125)
        );
        // Ratio 1/2 doubles the step
        assert_eq!(
            note_offset_delay(10, beat_ns, 0.5, 1.0),
            Duration::from_millis(100)
        );
        // The step is the pixel's own note length: a sixteenth at 120 BPM
        // lasts 125 ms, so half of it is 62 ms — never the 250 ms a bare beat
        // would give (that delay would outlive the step itself)
        assert_eq!(
            note_offset_delay(50, beat_ns, 1.0, 0.25),
            Duration::from_micros(62_500)
        );
        assert_eq!(
            note_offset_delay(50, beat_ns, 1.0, 2.0),
            Duration::from_millis(500)
        );
        // Defensive ratio, length and percent bounds
        assert_eq!(
            note_offset_delay(10, beat_ns, 0.0, 1.0),
            Duration::from_millis(50)
        );
        assert_eq!(
            note_offset_delay(10, beat_ns, 1.0, 0.0),
            Duration::from_millis(50)
        );
        assert_eq!(
            note_offset_delay(200, beat_ns, 1.0, 1.0),
            Duration::from_millis(250)
        );
    }

    /// The note offset must never outlive the step it belongs to: a deferred
    /// articulation whose deadline fell after the next step would be
    /// superseded while still pending, and the Note Offs it carries would
    /// never be sent (a stuck note), while the note it announces never sounds.
    /// Holds for every note length, ternary length, tempo ratio and offset.
    #[test]
    fn note_offset_never_reaches_the_next_step() {
        let lengths = [0.25, 0.5, 2.0 / 3.0, 4.0 / 3.0, 1.0, 2.0, 4.0];
        for &beat_ns in &[200_000_000u64, 500_000_000, 3_000_000_000] {
            for &ratio in &crate::state::TEMPO_RATIOS {
                for &length in &lengths {
                    let interval = step_interval_ns(beat_ns, length, ratio);
                    // Each step is planned at the instant the previous one was
                    // played plus its interval: the pending articulation must
                    // be due strictly before that.
                    for percent in [1u8, 10, 25, 33, 49, 50] {
                        let delay =
                            note_offset_delay(percent, beat_ns, ratio, length).as_secs_f64();
                        assert!(
                            delay * 1e9 < interval,
                            "offset {percent}% of a {length}-beat step ({delay}s) \
                             reaches the next step ({interval}ns) at ratio {ratio}"
                        );
                    }
                }
            }
        }
    }

    /// End-to-end simulation of the bug this fixes: a long pixel followed by
    /// short ones. Every articulation must be due before the next one is
    /// planned, so the chain of supersessions can never form and the Note Off
    /// of the long note is always delivered by the next played step.
    #[test]
    fn a_deferred_articulation_always_lands_before_the_next_step() {
        let beat_ns = 500_000_000; // 120 BPM, ratio 1
        let percent = 50; // the UI maximum
                          // A whole note followed by sixteenths: the exact sequence that used to
                          // leave the whole note ringing forever
        let lengths = [4.0, 0.25, 0.25, 0.25, 0.25];
        let mut played_at = 0.0f64;
        let mut deadlines = Vec::new();
        for &length in &lengths {
            let delay = note_offset_delay(percent, beat_ns, 1.0, length).as_secs_f64();
            deadlines.push(played_at + delay);
            played_at += step_interval_ns(beat_ns, length, 1.0) / 1e9;
        }
        for pair in deadlines.windows(2) {
            assert!(
                pair[0] < pair[1],
                "articulation due at {:?} superseded by the next step at {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    // --- Chance (random play probability) ---

    #[test]
    fn chance_silences_at_the_probability_threshold() {
        // The step plays when the roll is below the probability.
        assert!(!chance_silences_at(0, 1)); // roll 0 < 1: plays
        assert!(chance_silences_at(1, 1)); // 1 >= 1: silenced
        assert!(!chance_silences_at(49, 50)); // 49 < 50: plays
        assert!(chance_silences_at(50, 50)); // 50 >= 50: silenced
                                             // 100 plays on every roll (0-99)
        for roll in 0..100u8 {
            assert!(!chance_silences_at(roll, 100), "roll {roll}");
        }
        // A probability above 100 is clamped, never silencing past that
        assert!(!chance_silences_at(99, 255));
    }

    #[test]
    fn chance_rolls_stay_in_range_and_vary() {
        let mut seen = HashSet::new();
        for _ in 0..200 {
            let roll = (next_rand() % 100) as u8;
            assert!(roll < 100);
            seen.insert(roll);
        }
        // 200 draws over 100 values: a degenerate PRNG would repeat far less
        assert!(
            seen.len() > 50,
            "draws should vary, got {} values",
            seen.len()
        );
    }

    #[test]
    fn articulation_retrigger_depends_on_lengths_sustain_legato_and_gate() {
        // Note lengths always retrigger, whatever the articulation
        assert!(articulation_retrigger(true, false, false, 0));
        assert!(articulation_retrigger(true, true, false, 0));
        assert!(articulation_retrigger(true, false, false, 40));

        // Legato ties identical notes: no forced retrigger even with lengths
        assert!(!articulation_retrigger(true, true, true, 0));
        assert!(!articulation_retrigger(true, true, true, 40));

        // Sustained without note lengths: the next note holds, no retrigger
        assert!(!articulation_retrigger(false, true, false, 40));

        // Pizzicato without note lengths: a non-zero gate keeps the flags
        // set, so the retrigger must be forced; a zero gate relies on the
        // immediate Note Off clearing them
        assert!(articulation_retrigger(false, false, false, 40));
        assert!(!articulation_retrigger(false, false, false, 0));
    }

    // --- Note lengths: binary vs ternary ---

    const ALL_LENGTHS: [NoteLength; 5] = [
        NoteLength::Whole,
        NoteLength::Half,
        NoteLength::Quarter,
        NoteLength::Eighth,
        NoteLength::Sixteenth,
    ];

    #[test]
    fn length_beats_applies_the_ternary_factor() {
        assert_eq!(length_beats(NoteLength::Quarter, false), 1.0);
        assert_eq!(length_beats(NoteLength::Quarter, true), 2.0 / 3.0);
        assert_eq!(length_beats(NoteLength::Eighth, true), 1.0 / 3.0);
        assert_eq!(length_beats(NoteLength::Sixteenth, true), 1.0 / 6.0);
        assert_eq!(length_beats(NoteLength::Whole, true), 8.0 / 3.0);
    }

    #[test]
    fn the_play_pattern_pins_every_step_to_its_single_length() {
        // Pattern on: every played step takes the pattern's length, whatever
        // the brightness — so the reversed mapping has nothing to map.
        let mut config = SynthConfig {
            note_lengths: vec![NoteLength::Whole, NoteLength::Sixteenth],
            pattern_length: Some(NoteLength::Eighth),
            play_pattern: PlayPattern {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(step_note_length(&config, 0), Some(0.5));
        assert_eq!(step_note_length(&config, 127), Some(0.5));
        // A rest lasts the same step as a played pixel
        assert_eq!(pattern_step_length(&config), step_note_length(&config, 64));

        // The ternary division applies to the single length too
        config.note_length_ternary = true;
        assert_eq!(pattern_step_length(&config), Some(1.0 / 3.0));

        // Reversal changes nothing while the pattern drives the reading
        config.note_length_ternary = false;
        config.note_length_reversed = true;
        assert_eq!(step_note_length(&config, 0), Some(0.5));
        assert_eq!(step_note_length(&config, 127), Some(0.5));

        // Pattern off: the brightness picks among the enabled lengths again
        config.play_pattern.enabled = false;
        assert_ne!(step_note_length(&config, 0), step_note_length(&config, 127));
    }

    #[test]
    fn a_pattern_without_a_picked_length_uses_the_shortest_enabled_one() {
        // A session saved before the field existed: the shortest enabled
        // length becomes the step, exactly what the UI displays.
        let config = SynthConfig {
            note_lengths: vec![NoteLength::Whole, NoteLength::Quarter],
            play_pattern: PlayPattern {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(config.pattern_length, None);
        assert_eq!(pattern_step_length(&config), Some(1.0));
    }

    #[test]
    fn the_legato_tie_is_ignored_while_the_pattern_drives_the_reading() {
        let mut config = SynthConfig {
            note_legato: true,
            ..Default::default()
        };
        assert!(legato_tie(&config));
        config.play_pattern.enabled = true;
        assert!(!legato_tie(&config));
        // The stored value is untouched: it comes back with the pattern off
        assert!(config.note_legato);
        config.play_pattern.enabled = false;
        assert!(legato_tie(&config));
    }

    #[test]
    fn every_note_length_lands_on_the_wake_grid() {
        // The 1/12-beat wake grid represents every binary length and every
        // triplet exactly: each duration is an integer number of wakes.
        for ternary in [false, true] {
            for length in ALL_LENGTHS {
                let wakes = length_beats(length, ternary) * WAKES_PER_BEAT as f64;
                assert_eq!(
                    wakes,
                    wakes.round(),
                    "{length:?} (ternary={ternary}) is off the wake grid"
                );
            }
        }
    }

    // --- Timing accuracy ---

    #[test]
    fn wake_period_is_exact_to_the_nanosecond() {
        // 120 BPM: a beat is 500 ms, a wake 41.666 ms (the historical
        // integer-ms division gave 41 ms, i.e. ~122 BPM)
        assert_eq!(wake_period_ns(120), 41_666_666);
        assert_eq!(wake_period_ns(120) * WAKES_PER_BEAT, 499_999_992);
        // 300 BPM: 200 ms beat (the old code: 16 ms wakes = 312.5 BPM)
        assert_eq!(wake_period_ns(300), 16_666_666);
        // Every tempo of the range stays within 1 µs per beat of exact
        for bpm in 20..=300u32 {
            let beat = wake_period_ns(bpm) * WAKES_PER_BEAT;
            let exact = 60_000_000_000u64 / bpm as u64;
            assert!(
                exact - beat < 1_000,
                "{bpm} BPM drifts by {} ns",
                exact - beat
            );
        }
        // Defensive: 0 BPM never divides by zero
        assert!(wake_period_ns(0) > 0);
    }

    #[test]
    fn pacer_absorbs_the_work_time_instead_of_drifting() {
        // The deadline grid is fixed: whatever time the work of a wake
        // takes (here 30 ms out of 41 ms), deadline n stays start + n·period
        let start = Instant::now();
        let mut pacer = Pacer { next: start };
        let period = Duration::from_nanos(wake_period_ns(120));
        let mut now = start;
        for n in 1..=1_000u32 {
            now += Duration::from_millis(30); // the wake's processing time
            let (deadline, skipped) = pacer.advance(period, now);
            assert_eq!(deadline, start + period * n);
            assert_eq!(skipped, 0);
            now = deadline; // slept until the deadline
        }
    }

    #[test]
    fn pacer_absorbs_a_short_lateness_without_skipping_a_slot() {
        let start = Instant::now();
        let mut pacer = Pacer { next: start };
        let period = Duration::from_millis(40);
        // 5 ms late: the wake runs at once and the grid is untouched
        let now = start + Duration::from_millis(45);
        let (deadline, skipped) = pacer.advance(period, now);
        assert_eq!(deadline, start + period);
        assert!(deadline <= now, "the wake must run at once");
        assert_eq!(skipped, 0);
        // ...and the next one is back on the grid, in the future
        let (deadline, skipped) = pacer.advance(period, now);
        assert_eq!(deadline, start + 2 * period);
        assert_eq!(skipped, 0);
    }

    #[test]
    fn pacer_skips_the_slots_a_stall_swallowed() {
        let start = Instant::now();
        let mut pacer = Pacer { next: start };
        let period = Duration::from_millis(40);
        // A 100 ms stall: two slots are due (40 and 80 ms). Only the last one
        // runs at once — never a burst — and the other is reported as skipped.
        let now = start + Duration::from_millis(100);
        let (deadline, skipped) = pacer.advance(period, now);
        assert_eq!(deadline, start + 2 * period);
        assert!(deadline <= now, "the wake must run at once, not be queued");
        assert_eq!(skipped, 1);
        // The next deadline is in the future again, still on the same grid
        let (deadline, skipped) = pacer.advance(period, now);
        assert_eq!(deadline, start + 3 * period);
        assert!(deadline > now);
        assert_eq!(skipped, 0);
    }

    /// A system sleep must not re-anchor the grid on "now": the slots that
    /// elapsed are skipped and reported, so the caller can move its musical
    /// position with the real time (the bar grid does not slide silently).
    #[test]
    fn pacer_keeps_the_grid_across_a_system_sleep() {
        let start = Instant::now();
        let mut pacer = Pacer { next: start };
        let period = Duration::from_millis(40);
        let now = start + Duration::from_secs(3_600);
        let (deadline, skipped) = pacer.advance(period, now);
        assert_eq!(skipped, 89_999);
        // 90 000 periods after the anchor: still the original grid
        assert_eq!(deadline, start + 90_000 * period);
    }

    // --- Accumulator ---

    /// Runs the accumulator of one synth over `wakes` master wakes (no
    /// quantize), returning the wake index of every step. `lengths` is the
    /// note length (in beats) of every step, None = quarter-note steps.
    fn simulate_steps(ratio: f64, length: Option<f64>, wakes: u64) -> Vec<u64> {
        let mut acc = 0.0f64;
        let mut steps = vec![0u64];
        if let Some(l) = length {
            acc = 1.0 - l;
        }
        for wake in 1..wakes {
            acc += ratio / WAKES_PER_BEAT as f64;
            if acc < 1.0 - ACC_EPSILON {
                continue;
            }
            let carry = acc - 1.0;
            acc = carry;
            if let Some(l) = length {
                acc = 1.0 - l + carry;
            }
            steps.push(wake);
        }
        steps
    }

    #[test]
    fn exact_ratios_stay_locked_on_the_master_grid() {
        // Over 100 master beats, every UI ratio steps exactly ratio × 100
        // times with no cumulative drift — including 2/3 and 4/3, whose
        // historical truncated decimals (0.66, 1.33) slipped a step
        for &ratio in &crate::state::TEMPO_RATIOS {
            let steps = simulate_steps(ratio, None, 100 * WAKES_PER_BEAT);
            let expected = (ratio * 100.0).ceil() as usize;
            assert_eq!(steps.len(), expected, "ratio {ratio}");
            // The k-th step lands on the k-th exact step time, rounded up
            // to the wake grid
            for (k, &wake) in steps.iter().enumerate() {
                let exact = k as f64 * WAKES_PER_BEAT as f64 / ratio;
                assert!(
                    (wake as f64 - exact) >= -1e-6 && (wake as f64 - exact) < 1.0,
                    "ratio {ratio}: step {k} at wake {wake}, exact {exact}"
                );
            }
        }
        // The truncated 0.66 drifted: after 100 beats it is a step behind
        let legacy = simulate_steps(0.66, None, 100 * WAKES_PER_BEAT);
        assert!(legacy.len() < 67);
    }

    #[test]
    fn note_lengths_keep_the_accumulator_overshoot() {
        // Ratio 4/3 with eighth notes: a pixel every 0.5 synth beats =
        // 0.375 master beats = 4.5 wakes — off the wake grid. Keeping the
        // overshoot alternates 5- and 4-wake gaps around the exact time;
        // discarding it (the historical code) made every gap 5 wakes, a
        // drift of 0.5 wake per step.
        let steps = simulate_steps(4.0 / 3.0, Some(0.5), 90 * WAKES_PER_BEAT);
        let n = steps.len() - 1;
        let exact = n as f64 * 4.5;
        let last = *steps.last().unwrap() as f64;
        assert!((last - exact).abs() < 1.0, "drift: {last} vs {exact}");
    }

    #[test]
    fn normalize_tempo_ratio_snaps_to_the_nearest_offered_fraction() {
        use crate::state::normalize_tempo_ratio;
        assert_eq!(normalize_tempo_ratio(0.66), 2.0 / 3.0);
        assert_eq!(normalize_tempo_ratio(1.33), 4.0 / 3.0);
        assert_eq!(normalize_tempo_ratio(0.75), 0.75);
        assert_eq!(normalize_tempo_ratio(0.1), 0.5);
        assert_eq!(normalize_tempo_ratio(9.0), 2.0);
        assert_eq!(normalize_tempo_ratio(f64::NAN), 1.0);
        // 5/4 is no longer offered: it snaps to the nearest fraction
        assert_eq!(normalize_tempo_ratio(1.25), 4.0 / 3.0);
        // An arbitrary hand-edited ratio is brought to the nearest fraction
        assert_eq!(normalize_tempo_ratio(0.9), 1.0);
        assert_eq!(normalize_tempo_ratio(2.0), 2.0);
    }

    // --- Polyphonic note sharing ---

    fn voices(state: [(u8, bool); 3]) -> [ChannelVoice; 3] {
        state.map(|(note, note_is_on)| ChannelVoice { note, note_is_on })
    }

    #[test]
    fn a_pitch_shared_by_two_voices_is_played_once() {
        let idle = voices([(0, false); 3]);
        let plan = plan_poly_voices(&idle, [Some(60), Some(60), Some(64)], false);
        assert_eq!(plan.note_ons, vec![60, 64]);
        assert!(plan.note_offs.is_empty());
        // Only one voice owns the shared pitch
        assert_eq!(plan.sounding, [true, false, true]);
    }

    #[test]
    fn a_held_shared_pitch_is_kept_without_reattack() {
        // R holds 60; now R and G both want 60: no message at all
        let held = voices([(60, true), (0, false), (0, false)]);
        let plan = plan_poly_voices(&held, [Some(60), Some(60), None], false);
        assert!(plan.note_ons.is_empty() && plan.note_offs.is_empty());
        assert_eq!(plan.sounding, [true, false, false]);

        // R moves away while G still wants 60: the note keeps sounding,
        // G takes it over (no Note Off, no re-attack); R's new pitch starts
        let plan = plan_poly_voices(&held, [Some(62), Some(60), None], false);
        assert_eq!(plan.note_offs, Vec::<u8>::new());
        assert_eq!(plan.note_ons, vec![62]);
        assert_eq!(plan.sounding, [true, true, false]);
    }

    #[test]
    fn retrigger_reattacks_a_shared_pitch_once() {
        let held = voices([(60, true), (0, false), (64, true)]);
        let plan = plan_poly_voices(&held, [Some(60), Some(60), Some(64)], true);
        // Every held pitch released once, every wanted pitch attacked once
        assert_eq!(plan.note_offs, vec![60, 64]);
        assert_eq!(plan.note_ons, vec![60, 64]);
        assert_eq!(plan.sounding.iter().filter(|&&s| s).count(), 2);
    }

    #[test]
    fn released_voices_send_their_note_off_once() {
        // Legacy state where two voices hold the same pitch: one Note Off
        let held = voices([(60, true), (60, true), (0, false)]);
        let plan = plan_poly_voices(&held, [None, None, None], false);
        assert_eq!(plan.note_offs, vec![60]);
        assert!(plan.note_ons.is_empty());
        assert_eq!(plan.sounding, [false; 3]);
    }

    // --- Grid resize ---

    #[test]
    fn grid_resize_keeps_the_playhead_on_its_cell() {
        let zones = [Zone::from_rect(0, 0, 0, 4, 2)];
        let old = CachedSequence {
            width: 8,
            height: 4,
            sequence: build_pixel_sequence(&zones, 8, 4, ReadingDirection::LeftToRight, false),
        };
        let new = CachedSequence {
            width: 6,
            height: 3,
            sequence: build_pixel_sequence(&zones, 6, 3, ReadingDirection::LeftToRight, false),
        };
        // Cursor 5 = cell (1, 1) in the old grid; same cell in the new one
        let cursor = cursor_after_resize(&old, 5, &new);
        assert_eq!(new.sequence[cursor], 6 + 1);
        // A cell clipped away restarts the reading
        let narrow = CachedSequence {
            width: 2,
            height: 3,
            sequence: build_pixel_sequence(&zones, 2, 3, ReadingDirection::LeftToRight, false),
        };
        assert_eq!(cursor_after_resize(&old, 3, &narrow), 0);
    }

    // --- Metronome lifecycle ---

    #[test]
    fn a_single_metronome_thread_can_run() {
        let state = MetronomeState::default();
        let first = state.claim_start().expect("first start");
        // Already running: a second start is refused
        assert!(state.claim_start().is_none());
        // Stop then immediate start: the old thread's generation is stale,
        // so it exits at its next wake instead of running alongside
        state.request_stop();
        let second = state.claim_start().expect("restart");
        assert_ne!(first, second);
        assert_ne!(state.generation.load(Ordering::Acquire), first);
        assert_eq!(state.generation.load(Ordering::Acquire), second);
    }

    /// The stepping order must follow the ids, not the map's arbitrary order:
    /// a wake then sends its notes in the same order on every run, whatever the
    /// insertion order was (a renumbering rebuilds the map).
    #[test]
    fn synths_are_stepped_in_id_order() {
        let mut synths: HashMap<u32, Synth> = HashMap::new();
        for id in [5u32, 2, 9, 1, 7] {
            synths.insert(id, Synth::new(id));
        }
        let mut order: Vec<u32> = Vec::new();
        // Extra capacity from a previous wake must not leak into the result
        order.extend([42u32, 43]);
        step_order(&synths, &mut order);
        assert_eq!(order, vec![1, 2, 5, 7, 9]);
        // Every id still resolves after the sort (the map is untouched)
        assert!(order.iter().all(|id| synths.contains_key(id)));
    }

    /// A stop completes before the command returns: the thread handle is joined,
    /// so an immediate restart cannot overlap the outgoing thread's last wake.
    #[test]
    fn stopping_joins_the_running_thread() {
        let state = MetronomeState::default();
        let running = state.running.clone();
        // A stand-in for the metronome thread: it only waits for the stop.
        let handle = std::thread::spawn({
            let running = running.clone();
            move || {
                while running.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });
        *state.handle.lock_safe() = Some((0, handle));
        let generation = state.claim_start().expect("the engine is claimable");
        assert_eq!(state.generation.load(Ordering::Acquire), generation);

        state.request_stop();
        assert!(state.generation.load(Ordering::Acquire) > generation);
        state.join_thread();

        // Join returned: the thread is gone and the handle consumed
        assert!(state.handle.lock_safe().is_none());
        assert!(!state.running.load(Ordering::Acquire));
    }

    #[test]
    fn running_is_cleared_when_the_thread_exits_even_by_a_panic() {
        let state = MetronomeState::default();
        let mine = state.claim_start().unwrap();
        let guard = RunningGuard {
            running: state.running.clone(),
            generation: state.generation.clone(),
            mine,
        };
        let _ = std::thread::spawn(move || {
            let _guard = guard;
            panic!("metronome thread crash");
        })
        .join();
        assert!(!state.running.load(Ordering::Acquire));
        // ...so the metronome can be started again
        assert!(state.claim_start().is_some());
    }

    #[test]
    fn an_old_thread_exiting_does_not_clear_a_newer_one() {
        let state = MetronomeState::default();
        let old = state.claim_start().unwrap();
        state.request_stop();
        let _new = state.claim_start().unwrap();
        drop(RunningGuard {
            running: state.running.clone(),
            generation: state.generation.clone(),
            mine: old,
        });
        assert!(state.running.load(Ordering::Acquire));
    }

    /// A thread whose generation is still current owns the engine: the stop
    /// path must never wait for it (a start that sneaked in between the stop
    /// request and the join would otherwise block the command forever).
    #[test]
    fn a_live_thread_is_never_joined() {
        let state = MetronomeState::default();
        let generation = state.claim_start().expect("the engine is claimable");
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        // Stand-in that never exits on its own: joining it would block
        let handle = std::thread::spawn(move || {
            let _ = rx.recv();
        });
        *state.handle.lock_safe() = Some((generation, handle));

        state.join_thread();

        assert!(
            state.handle.lock_safe().is_some(),
            "the live thread must be left alone"
        );
        drop(tx); // let the stand-in finish
    }

    // --- Wake output (locks vs. ports and webview) ---

    /// A step's articulation is applied to the playback flags at once (the
    /// state must stay coherent with what will sound) but the messages are
    /// queued: the caller decides where they are sent, after every synth of
    /// the wake has been stepped. The order is the planned one, with the
    /// routing captured with the messages.
    #[test]
    fn the_tick_queues_its_messages_until_the_flush() {
        let midi = MidiState::default();
        let mut synth = Synth::new(1);
        synth.config.midi_port = 3;
        synth.config.channel = 5;
        let mut out = WakeOutput::default();

        let plan = ArticulationPlan {
            messages: vec![
                NoteMessage::Off { note: 60 },
                NoteMessage::On {
                    note: 62,
                    velocity: 100,
                },
            ],
            state: ArticulationState::Mono {
                note: 62,
                note_is_on: true,
                active_note: true,
            },
        };
        apply_plan(&mut synth, plan, &mut out);

        assert_eq!(synth.playback.note, 62);
        assert!(synth.playback.note_is_on);
        assert!(
            midi.recorded_notes.lock_safe().is_empty(),
            "a message was sent under the synth lock"
        );

        // A queued pizzicato release joins the same batch
        synth.config.note_sustain = false;
        synth.release_notes_with(|note| out.push_off(3, 5, note));
        assert!(!synth.playback.note_is_on);
        assert!(midi.recorded_notes.lock_safe().is_empty());

        out.flush_notes(&midi);

        assert_eq!(
            midi.recorded_notes.lock_safe().clone(),
            vec![
                RecordedNote::Off {
                    port: 3,
                    channel: 5,
                    note: 60
                },
                RecordedNote::On {
                    port: 3,
                    channel: 5,
                    note: 62,
                    velocity: 100
                },
                RecordedNote::Off {
                    port: 3,
                    channel: 5,
                    note: 62
                },
            ]
        );
    }

    // --- Transport teardown ---
    /// A synth holding a note without being driven, a playing one and an
    /// armed one: the teardown must release them all and report them.
    #[test]
    fn stop_all_synths_releases_every_note_and_reports_the_stopped_synths() {
        let midi = MidiState::default();
        let state = SynthState::default();

        // 1: playing, one monophonic note and one polyphonic voice sounding
        let mut playing = Synth::new(1);
        playing.playback.playing = true;
        playing.playback.note = 60;
        playing.playback.note_is_on = true;
        playing.playback.poly_voices[1] = ChannelVoice {
            note: 64,
            note_is_on: true,
        };
        // 2: armed, waiting for its launch boundary
        let mut armed = Synth::new(2);
        armed.playback.armed = true;
        armed.playback.start_pending = true;
        // 3: stopped, but still holding a note the engine lost track of
        let mut stray = Synth::new(3);
        stray.playback.note = 72;
        stray.playback.note_is_on = true;
        // 4: idle
        let idle = Synth::new(4);
        {
            let mut synths = state.synths.lock_safe();
            for synth in [playing, armed, stray, idle] {
                synths.insert(synth.id, synth);
            }
        }
        // The engine started those three notes
        midi.note_on(0, 0, 60, 100);
        midi.note_on(0, 0, 64, 100);
        midi.note_on(0, 0, 72, 100);

        let stopped = stop_all_synths(&state, &midi);

        // Every driven synth is reported, the idle one is not, and the ids are
        // sorted whatever the HashMap order
        assert_eq!(stopped, vec![1, 2, 3]);
        {
            let synths = state.synths.lock_safe();
            for id in 1..=3u32 {
                let synth = &synths[&id];
                assert_eq!(
                    synth.playback_state(),
                    SynthPlaybackState::Stopped,
                    "synth {id} is still reported as driven"
                );
                assert!(
                    !synth.playback.note_is_on,
                    "synth {id} still holds its monophonic note"
                );
                assert!(
                    synth.playback.poly_voices.iter().all(|v| !v.note_is_on),
                    "synth {id} still holds a polyphonic voice"
                );
            }
        }
        // One Note Off per Note On, with nothing left on
        let mut offs: Vec<(u8, u8)> = midi
            .recorded_notes
            .lock_safe()
            .iter()
            .filter_map(|message| match *message {
                RecordedNote::Off { channel, note, .. } => Some((channel, note)),
                RecordedNote::On { .. } => None,
            })
            .collect();
        offs.sort_unstable();
        assert_eq!(offs, vec![(0, 60), (0, 64), (0, 72)]);
    }

    /// The UI's idle path runs `panic_all` then `stop_metronome`: the second
    /// teardown must find nothing left to do (no duplicate event, no second
    /// Note Off on an already released note).
    #[test]
    fn the_engine_teardown_is_idempotent() {
        let midi = MidiState::default();
        let state = SynthState::default();
        let mut synth = Synth::new(1);
        synth.playback.playing = true;
        synth.playback.note = 60;
        synth.playback.note_is_on = true;
        state.synths.lock_safe().insert(1, synth);
        midi.note_on(0, 0, 60, 100);

        assert_eq!(stop_all_synths(&state, &midi), vec![1]);
        let after_first = midi.recorded_notes.lock_safe().len();
        assert_eq!(stop_all_synths(&state, &midi), Vec::<u32>::new());
        assert_eq!(
            midi.recorded_notes.lock_safe().len(),
            after_first,
            "the second teardown sent a message"
        );
    }

    // --- Clock sync phase ---

    #[test]
    fn start_message_aligns_the_next_wake_on_a_beat() {
        let state = MetronomeState::default();
        for _ in 0..37 {
            register_pulse(&state.clock, 0);
        }
        on_clock_start(&state, "daw");
        // The next wake fires on the very next pulse, as wake 0 (a beat)
        let anchor = state.clock.anchor.load(Ordering::Acquire);
        assert_eq!(anchor + PULSES_PER_WAKE, 38);
        assert_eq!(state.clock.start_wake.load(Ordering::Acquire), 0);
        // The pulse reaching 38 is the beat's first: position 0
        let phase = state.clock.beat_origin().unwrap();
        assert_eq!(pulse_position(38, phase), 0);
        assert_eq!(pulse_position(38 + 24, phase), 0);
        assert_eq!(pulse_position(38 + 6, phase), 6);
    }

    #[test]
    fn song_position_then_continue_resumes_mid_beat() {
        let state = MetronomeState::default();
        for _ in 0..10 {
            register_pulse(&state.clock, 0);
        }
        // Resume from the 3rd sixteenth of a bar (position 2 × 6 = 12)
        on_song_position(&state, "daw", 2);
        on_clock_continue(&state, "daw");
        assert_eq!(state.clock.start_wake.load(Ordering::Acquire), 6);
        let phase = state.clock.beat_origin().unwrap();
        assert_eq!(pulse_position(11, phase), 12);
        // The position was consumed: a later plain Continue is a beat start
        on_clock_continue(&state, "daw");
        assert_eq!(state.clock.start_wake.load(Ordering::Acquire), 0);
    }

    #[test]
    fn sync_engage_lands_on_the_senders_wake_grid() {
        // Sender phase: pulse count 38 is a beat start (see above)
        let phase = 38 % 24;
        // Engaging at pulse count 41 (position 3): the next even position
        // is 4, at count 42 → wake 2 of the beat
        let (anchor, wake) = sync_engage_anchor(41, 999, Some(phase));
        assert_eq!(anchor + PULSES_PER_WAKE, 42);
        assert_eq!(wake, 2);
        // At count 40 (position 2): next even position 4 is two pulses away
        let (anchor, wake) = sync_engage_anchor(40, 999, Some(phase));
        assert_eq!(anchor + PULSES_PER_WAKE, 42);
        assert_eq!(wake, 2);
        // Unknown phase: the internal wake counter is kept, no jump
        assert_eq!(sync_engage_anchor(41, 7, None), (41, 7));
    }

    #[test]
    fn bar_lengths_are_whole_numbers_of_wakes() {
        assert_eq!(wakes_per_unit(TimeSignature::FourFour), 12);
        assert_eq!(wakes_per_unit(TimeSignature::SixEight), 6);
        assert_eq!(bar_wakes(TimeSignature::FourFour), 48);
        assert_eq!(bar_wakes(TimeSignature::ThreeFour), 36);
        assert_eq!(bar_wakes(TimeSignature::TwoFour), 24);
        assert_eq!(bar_wakes(TimeSignature::SixEight), 36);
        assert_eq!(bar_wakes(TimeSignature::FiveFour), 60);
        // 7/8 is not a whole number of quarter notes (3.5) but is whole in
        // wakes: 7 eighths of 6 wakes
        assert_eq!(bar_wakes(TimeSignature::SevenEight), 42);
    }

    #[test]
    fn accent_slot_reduces_the_played_step_counter() {
        // The accent no longer samples the master clock: the slot is the
        // synth's own played-step counter, reduced modulo the numerator.
        let mut playback = Playback::default();
        for (stored, numerator, slot) in [
            (0usize, 4usize, 0usize),
            (3, 4, 3),
            (4, 4, 0),
            (7, 4, 3),
            // A signature change mid-playback reduces instead of overflowing
            (3, 3, 0),
            (5, 6, 5),
            (15, 1, 0),
        ] {
            playback.accent_slot = stored;
            assert_eq!(step_accent_slot(&playback, numerator), slot);
        }
        // A degenerate numerator (never produced by the sanitizer) is safe
        assert_eq!(step_accent_slot(&playback, 0), 0);
    }

    #[test]
    fn accent_percent_is_neutral_when_disabled_or_off_grid() {
        let levels = AccentLevels::default();
        let pattern = TimeSignature::FourFour.default_accent_pattern();
        // Disabled: neutral whatever the slot
        assert_eq!(
            accent_percent(TimeSignature::FourFour, levels, &pattern, false, 0),
            100
        );
        // Past the bar's slots: neutral (defensive, the slot is always reduced)
        assert_eq!(
            accent_percent(TimeSignature::FourFour, levels, &pattern, true, 4),
            100
        );
        // Enabled: the downbeat reads the strong level, the off-beat weak
        assert_eq!(
            accent_percent(TimeSignature::FourFour, levels, &pattern, true, 0),
            levels.strong
        );
        assert_eq!(
            accent_percent(TimeSignature::FourFour, levels, &pattern, true, 1),
            levels.weak
        );
        // Disabled: the velocity itself goes through untouched
        assert_eq!(apply_accent(87, 100), 87);
    }

    #[test]
    fn apply_accent_scales_and_clamps_the_velocity() {
        assert_eq!(apply_accent(100, 100), 100);
        assert_eq!(apply_accent(100, 70), 70);
        assert_eq!(apply_accent(100, 110), 110);
        // Never silenced, never above the MIDI ceiling
        assert_eq!(apply_accent(100, 0), 1);
        assert_eq!(apply_accent(127, 200), 127);
        assert_eq!(apply_accent(1, 0), 1);
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    /// Real-time check of the pacer: 1.5 s at 300 BPM (the shortest wake,
    /// 16.7 ms) with a simulated workload of up to 8 ms per wake. The
    /// elapsed time must match the theoretical duration closely — the
    /// historical sleep-after-work loop drifted by the work time on every
    /// wake (here ~50 % slow) on top of the integer-ms truncation.
    #[test]
    fn pacer_keeps_real_time_under_load() {
        let period = Duration::from_nanos(wake_period_ns(300));
        let wakes = 90u32;
        let start = Instant::now();
        let mut pacer = Pacer { next: start };
        for i in 0..wakes {
            // Variable processing time (0..8 ms)
            let work = Duration::from_micros((i % 9) as u64 * 1_000);
            let busy = Instant::now();
            while busy.elapsed() < work {
                std::hint::spin_loop();
            }
            let _ = pacer.wait(period);
        }
        let elapsed = start.elapsed();
        let expected = period * wakes;
        let drift = elapsed.as_secs_f64() - expected.as_secs_f64();
        assert!(
            drift.abs() < 0.015,
            "expected {expected:?}, took {elapsed:?} (drift {:.1} ms)",
            drift * 1000.0
        );
    }

    fn play_pattern(steps: &[bool]) -> crate::state::PlayPattern {
        crate::state::PlayPattern {
            enabled: true,
            steps: steps.to_vec(),
            sections: 1,
        }
    }

    #[test]
    fn play_pattern_gate_advances_the_index_and_skips_rests() {
        // Pattern play / rest: step 0 plays, step 1 is a rest, then loops
        let mut synth = Synth::new(1);
        synth.config.play_pattern = play_pattern(&[true, false]);

        let gate = play_pattern_gate(&mut synth);
        assert_eq!((gate.step, gate.plays, gate.enabled), (0, true, true));
        assert_eq!(synth.playback.pattern_step, 1);

        let gate = play_pattern_gate(&mut synth);
        assert_eq!((gate.step, gate.plays, gate.enabled), (1, false, true));
        assert_eq!(synth.playback.pattern_step, 0);

        let gate = play_pattern_gate(&mut synth);
        assert_eq!((gate.step, gate.plays), (0, true));
    }

    #[test]
    fn play_pattern_gate_keeps_a_held_note_across_a_rest() {
        // A held note (sustain) is not released by an unchecked step: its
        // length is respected, the next played step re-articulates it.
        let mut synth = Synth::new(1);
        synth.config.play_pattern = play_pattern(&[true, false]);
        synth.playback.note_is_on = true;
        synth.playback.note = 60;
        synth.playback.pattern_step = 1;

        let gate = play_pattern_gate(&mut synth);
        assert!(!gate.plays);
        assert_eq!(gate.step, 1);
        assert!(synth.playback.note_is_on);

        // Not stuck forever: stopping releases it
        synth.stop_playback(&MidiState::default());
        assert!(!synth.playback.note_is_on);
        assert_eq!(synth.playback.pattern_step, 0);
    }

    #[test]
    fn play_pattern_gate_is_transparent_when_disabled() {
        let mut synth = Synth::new(1);
        synth.config.play_pattern = crate::state::PlayPattern {
            enabled: false,
            steps: vec![false, false],
            sections: 1,
        };
        for _ in 0..4 {
            let gate = play_pattern_gate(&mut synth);
            assert_eq!((gate.step, gate.plays, gate.enabled), (0, true, false));
            assert_eq!(synth.playback.pattern_step, 0);
        }
    }

    #[test]
    fn next_pattern_step_plays_peeks_at_the_next_index() {
        let mut synth = Synth::new(1);
        synth.config.play_pattern = play_pattern(&[true, false]);

        // After a played step (index advanced to 1), the next step is a rest
        synth.playback.pattern_step = 1;
        assert!(!next_pattern_step_plays(&synth));

        // After a rest (index back to 0), the next step plays
        synth.playback.pattern_step = 0;
        assert!(next_pattern_step_plays(&synth));

        // A disabled pattern always plays
        synth.config.play_pattern.enabled = false;
        assert!(next_pattern_step_plays(&synth));
    }

    #[test]
    fn upcoming_targets_lead_the_next_pixel_and_pattern_step() {
        // Pattern disabled: the next step always plays, there is no halo
        let mut synth = Synth::new(1);
        let sequence = [4usize, 9];
        assert_eq!(upcoming_targets(&synth, &sequence), (Some(4), None));

        // The announcement cursor is a pixel index, not a sequence index
        synth.playback.cursor = 1;
        assert_eq!(upcoming_targets(&synth, &sequence), (Some(9), None));
        synth.playback.cursor = 0;

        // Pattern enabled, the next step is a rest: the halo is announced,
        // the cursor must stay on its pixel (no early jump to the next play)
        synth.config.play_pattern = play_pattern(&[true, false]);
        synth.playback.pattern_step = 1;
        assert_eq!(upcoming_targets(&synth, &sequence), (None, Some(1)));

        // Last rest before a played step: the cursor is announced too
        synth.playback.pattern_step = 0;
        assert_eq!(upcoming_targets(&synth, &sequence), (Some(4), Some(0)));

        // Empty sequence: nothing to draw (the synth is stopping)
        assert_eq!(upcoming_targets(&synth, &[]), (None, Some(0)));
    }

    #[test]
    fn playhead_holds_on_a_skipped_step_and_resumes_on_the_same_pixel() {
        // Sequence of 4 pixels, starting on pixel 1. Pattern play / rest:
        // the rest leaves the cursor on pixel 1, the next played step
        // advances it to pixel 2 (never skipping a pixel).
        let mut synth = Synth::new(1);
        synth.config.play_pattern = play_pattern(&[true, false]);
        synth.playback.cursor = 1;
        let seq_len = 4;

        let mut seen = Vec::new();
        for _ in 0..4 {
            let pos = synth.playback.cursor % seq_len;
            let played = play_pattern_gate(&mut synth).plays;
            if played {
                let advance = advance_playhead(&synth.config, &synth.playback, pos, seq_len);
                synth.playback.cursor = advance.next;
                synth.playback.play_forward = advance.forward;
                synth.playback.end_pending = advance.end_pending;
            }
            seen.push((played, synth.playback.cursor));
        }
        assert_eq!(seen, vec![(true, 2), (false, 2), (true, 3), (false, 3)]);
    }

    #[test]
    fn playhead_wraps_loops_flips_and_ends_as_before() {
        let mut synth = Synth::new(1);
        synth.config.loop_enabled = true;
        let advance = advance_playhead(&synth.config, &synth.playback, 3, 4);
        assert_eq!(
            advance,
            PlayheadAdvance {
                next: 0,
                forward: true,
                end_pending: false
            }
        );

        // Back-and-forth: at the end the direction flips and steps back
        synth.config.loop_enabled = false;
        synth.config.back_and_forth = true;
        let advance = advance_playhead(&synth.config, &synth.playback, 3, 4);
        assert_eq!(
            advance,
            PlayheadAdvance {
                next: 2,
                forward: false,
                end_pending: false
            }
        );
        let mut playback = synth.playback.clone();
        playback.play_forward = false;
        let advance = advance_playhead(&synth.config, &playback, 0, 4);
        assert_eq!(
            advance,
            PlayheadAdvance {
                next: 1,
                forward: true,
                end_pending: false
            }
        );

        // One-shot: the end is pending, the synth stops on the next tick
        synth.config.back_and_forth = false;
        let advance = advance_playhead(&synth.config, &synth.playback, 3, 4);
        assert_eq!(
            advance,
            PlayheadAdvance {
                next: 3,
                forward: true,
                end_pending: true
            }
        );
    }

    #[test]
    fn play_pattern_follows_the_synth_tempo_ratio() {
        // 24 wakes = two metronome beats. A synth at 1/2 steps once, at 1
        // twice, at 3/2 three times: the pattern is counted in the synth's
        // own steps, never in raw metronome beats.
        fn steps_over(ratio: f64) -> usize {
            let mut accumulator = 0.0;
            let mut steps = 0;
            for _ in 0..24 {
                if wake_fires(&mut accumulator, ratio).is_some() {
                    steps += 1;
                }
            }
            steps
        }
        assert_eq!(steps_over(0.5), 1);
        assert_eq!(steps_over(1.0), 2);
        assert_eq!(steps_over(1.5), 3);
    }

    #[test]
    fn play_pattern_one_shot_reaches_its_end_despite_rests() {
        // One-shot over two pixels, pattern play / rest: the rest holds the
        // cursor, the next played step consumes the last pixel and raises
        // end_pending (the next tick stops the synth).
        let mut synth = Synth::new(1);
        synth.config.loop_enabled = false;
        synth.config.play_pattern = play_pattern(&[true, false]);
        let seq_len = 2;
        let mut ended = false;

        for _ in 0..6 {
            let pos = synth.playback.cursor % seq_len;
            let played = play_pattern_gate(&mut synth).plays;
            if played {
                let advance = advance_playhead(&synth.config, &synth.playback, pos, seq_len);
                synth.playback.cursor = advance.next;
                synth.playback.play_forward = advance.forward;
                synth.playback.end_pending = advance.end_pending;
                ended |= advance.end_pending;
            }
        }

        assert!(ended, "the one-shot sequence reached its end");
        assert_eq!(synth.playback.cursor, 1);
        assert!(synth.playback.end_pending);
    }

    /// Simulates the accent bookkeeping of `step_synth_once` for `steps`
    /// steps: the play pattern gate first (a rest computes no accent and
    /// leaves the cursor and the slot alone), then the accent slot read
    /// *before* the cursor and the slot advance together. Returns the slot
    /// read on each step (`None` on a rest, where no accent is computed at
    /// all).
    fn accented_steps(
        synth: &mut Synth,
        seq_len: usize,
        signature: TimeSignature,
        steps: usize,
    ) -> Vec<Option<usize>> {
        let mut read = Vec::new();
        for _ in 0..steps {
            if !play_pattern_gate(synth).plays {
                read.push(None);
                continue;
            }
            // The slot of the step about to play, before it advances.
            read.push(Some(step_accent_slot(
                &synth.playback,
                signature.numerator(),
            )));
            let pos = synth.playback.cursor % seq_len;
            let advance = advance_playhead(&synth.config, &synth.playback, pos, seq_len);
            synth.playback.cursor = advance.next;
            synth.playback.play_forward = advance.forward;
            synth.playback.end_pending = advance.end_pending;
            synth.playback.accent_slot =
                next_accent_slot(synth.playback.accent_slot, signature.numerator());
        }
        read
    }

    #[test]
    fn accent_slot_counts_the_played_steps_in_four_four() {
        // Pattern x x x x, ratio 1: one slot per played step, wrapping on the
        // bar.
        let mut synth = Synth::new(1);
        synth.config.loop_enabled = true;
        synth.config.accent_enabled = true;
        synth.config.play_pattern = play_pattern(&[true, true, true, true]);
        let read = accented_steps(&mut synth, 4, TimeSignature::FourFour, 9);
        assert_eq!(
            read,
            vec![
                Some(0),
                Some(1),
                Some(2),
                Some(3),
                Some(0),
                Some(1),
                Some(2),
                Some(3),
                Some(0),
            ]
        );
    }

    #[test]
    fn accent_slot_ignores_the_rests_of_the_play_pattern() {
        // Pattern x . x x: three played steps per pattern cycle, one slot
        // each — so the fourth played step (first of the next cycle) reads
        // slot 3, not 0. The rest computes no accent and moves neither the
        // cursor nor the slot.
        let mut synth = Synth::new(1);
        synth.config.loop_enabled = true;
        synth.config.play_pattern = play_pattern(&[true, false, true, true]);
        let read = accented_steps(&mut synth, 4, TimeSignature::FourFour, 8);
        assert_eq!(
            read,
            vec![
                Some(0),
                None,
                Some(1),
                Some(2),
                Some(3),
                None,
                Some(0),
                Some(1),
            ]
        );

        // A rest first: nothing is played, nothing moves
        let mut synth = Synth::new(1);
        synth.config.play_pattern = play_pattern(&[false, true]);
        synth.playback.cursor = 1;
        assert_eq!(
            accented_steps(&mut synth, 4, TimeSignature::FourFour, 1),
            vec![None]
        );
        assert_eq!(synth.playback.cursor, 1);
        assert_eq!(synth.playback.accent_slot, 0);
    }

    #[test]
    fn accent_slot_keeps_counting_through_the_sequence_loop() {
        // Five pixels in 4/4: the sequence wraps on 5, the accent measure on
        // the bar — the loop never resets the slot.
        let mut synth = Synth::new(1);
        synth.config.loop_enabled = true;
        synth.config.play_pattern = play_pattern(&[true, true, true, true]);
        let read = accented_steps(&mut synth, 5, TimeSignature::FourFour, 9);
        assert_eq!(
            read,
            vec![
                Some(0),
                Some(1),
                Some(2),
                Some(3),
                Some(0),
                Some(1),
                Some(2),
                Some(3),
                Some(0),
            ]
        );
        // The pixel cursor did wrap on the sequence meanwhile
        assert_eq!(synth.playback.cursor, 4);
    }

    /// Plays `wakes` metronome wakes at `ratio` and returns the accent slot
    /// read on every played step: the launch step at wake 0, then one per
    /// fired wake, paced exactly like the metronome thread (see
    /// `wake_fires` / `step_synth_once`). `length` is the played note length
    /// in the synth's own beats (ternary factor included) when note lengths
    /// are on: it rewinds the accumulator after every step.
    fn accent_slots_over(ratio: f64, length: Option<f64>, wakes: usize) -> Vec<Option<usize>> {
        let numerator = TimeSignature::FourFour.numerator();
        let mut synth = Synth::new(1);
        synth.config.loop_enabled = true;
        synth.config.accent_enabled = true;
        synth.config.play_pattern = play_pattern(&[true, true, true, true]);
        let seq_len = 4;

        // One played step: read the slot first, then advance, like
        // `step_synth_once`.
        fn play(synth: &mut Synth, seq_len: usize, numerator: usize) -> Option<usize> {
            let slot = step_accent_slot(&synth.playback, numerator);
            let pos = synth.playback.cursor % seq_len;
            let advance = advance_playhead(&synth.config, &synth.playback, pos, seq_len);
            synth.playback.cursor = advance.next;
            synth.playback.play_forward = advance.forward;
            synth.playback.end_pending = advance.end_pending;
            synth.playback.accent_slot = next_accent_slot(synth.playback.accent_slot, numerator);
            Some(slot)
        }

        let mut read = vec![play(&mut synth, seq_len, numerator)];
        let mut accumulator = 1.0 - length.unwrap_or(1.0);
        for _ in 0..wakes {
            accumulator += ratio / WAKES_PER_BEAT as f64;
            if accumulator < 1.0 - ACC_EPSILON {
                continue;
            }
            let carry = accumulator - 1.0;
            read.push(play(&mut synth, seq_len, numerator));
            accumulator = match length {
                Some(length) => 1.0 - length + carry,
                None => carry,
            };
        }
        read
    }

    #[test]
    fn accent_slot_repeats_only_on_the_accent_cycle_whatever_the_pacing() {
        // The accent is the synth's own step cycle, never the master wake
        // grid: whatever the tempo ratio or the note length (ternary included)
        // makes the steps as long or as short as it likes, consecutive played
        // steps never read the same slot — the downbeat cannot double.
        let triplet_quarter = Some(2.0 / 3.0);
        let triplet_eighth = Some(1.0 / 3.0);
        let plain_quarter = None;
        for (ratio, length, wakes, played) in [
            // ratio 1, quarter steps: one step per beat, the historical grid
            (1.0, plain_quarter, 48, 4usize),
            // Ternary: 8-wake steps (two steps in the first beat before)
            (1.0, triplet_quarter, 48, 6),
            // Ternary eighth: 4-wake steps, three per beat
            (1.0, triplet_eighth, 24, 6),
            // Fast ratios, no note lengths: the same doubling used to happen
            (1.5, plain_quarter, 48, 6),
            (2.0, plain_quarter, 24, 4),
            // Slow: each step lands in a different beat, nothing to dedupe
            (0.5, plain_quarter, 96, 4),
        ] {
            let read = accent_slots_over(ratio, length, wakes);
            assert_eq!(read.len(), played + 1, "ratio {ratio}, length {length:?}");
            let expected: Vec<Option<usize>> = (0..=played).map(|i| Some(i % 4)).collect();
            assert_eq!(read, expected, "ratio {ratio}, length {length:?}");
        }
    }

    #[test]
    fn accent_slot_survives_a_signature_change_without_panicking() {
        // The slot is reduced against the current numerator when it is read
        // and when it advances, so a signature change mid-playback can never
        // index past the accent pattern.
        let levels = AccentLevels::default();
        let mut synth = Synth::new(1);
        synth.config.play_pattern = play_pattern(&[true, true, true, true]);
        for signature in [
            TimeSignature::TwoFour,
            TimeSignature::ThreeFour,
            TimeSignature::FourFour,
            TimeSignature::FiveFour,
            TimeSignature::SixEight,
            TimeSignature::SevenEight,
            TimeSignature::TwelveEight,
        ] {
            let numerator = signature.numerator();
            let pattern = signature.default_accent_pattern();
            for stored in [0usize, 3, 4, 7, 15] {
                synth.playback.accent_slot = stored;
                let slot = step_accent_slot(&synth.playback, numerator);
                assert!(
                    slot < numerator,
                    "{signature:?}: slot {slot} past {numerator}"
                );
                assert!(next_accent_slot(stored, numerator) < numerator);
                // Reading it always lands on a level of the bar
                let _ = accent_percent(signature, levels, &pattern, true, slot);
            }
        }
        // 4/4 slot 3 into a 3/4 bar: reduced to the downbeat, then advances
        synth.playback.accent_slot = 3;
        assert_eq!(
            step_accent_slot(&synth.playback, TimeSignature::ThreeFour.numerator()),
            0
        );
        assert_eq!(next_accent_slot(3, 3), 1);
    }

    #[test]
    fn accent_slot_ignores_the_play_pattern_and_the_master_clock() {
        // The play pattern is not part of the accent anymore: the slot is the
        // synth's own counter in every mode, so enabling the pattern cannot
        // change where the accent falls.
        let mut pattern_on = Synth::new(1);
        pattern_on.config.loop_enabled = true;
        pattern_on.config.play_pattern = play_pattern(&[true, true, true, true]);
        let mut pattern_off = Synth::new(1);
        pattern_off.config.loop_enabled = true;
        assert_eq!(
            accented_steps(&mut pattern_on, 4, TimeSignature::FourFour, 6),
            accented_steps(&mut pattern_off, 4, TimeSignature::FourFour, 6)
        );

        // And a fresh playback (a launch, a rewind, a stop) starts on the
        // downbeat whatever the metronome's position: the counter is the only
        // input left.
        let fresh = Synth::new(1);
        assert_eq!(
            step_accent_slot(&fresh.playback, TimeSignature::FourFour.numerator()),
            0
        );
    }
}
