//! Deferred MIDI scheduler.
//!
//! Three features send MIDI messages after a delay:
//! - the pizzicato minimum gate: in the pizzicato articulation
//!   (`note_sustain = false`) with `pizzicato_gate_ms > 0`, the Note Off is
//!   deferred by that much so software synths whose envelope needs time to
//!   rise produce a real pluck (0 keeps the historical immediate Note Off);
//! - the manual step: a note played by the step button while the synth is
//!   paused rings for its step duration, then is released;
//! - the per-synth note offset: the whole articulation of a step (its Note
//!   Ons and the Note Offs they replace) is deferred by a share of the
//!   synth's step, so the note starts late without being shortened.
//!
//! A single long-lived thread owns the deadlines: scheduling only sends a
//! message on a channel (never spawns a thread, never blocks the metronome).
//! A scheduled event is cancelled when the synth's `note_generation` has
//! moved on, i.e. a newer articulation (or a release) superseded it. Synths
//! are targeted by their stable `uid`, so a renumbering in the meantime
//! cannot redirect an event to another synth.

use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use tauri::{AppHandle, Manager};

use crate::locks::MutexExt;
use crate::state::{ArticulationState, MidiState, Synth, SynthState};

/// One MIDI note message of a deferred articulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteMessage {
    On { note: u8, velocity: u8 },
    Off { note: u8 },
}

/// A Note Off to send once `deadline` passes, unless a newer articulation
/// (a bumped `note_generation`) supersedes it. `mono` is the monophonic
/// note to release, `poly` the notes of the sounding polyphonic voices
/// (each sounding pitch is owned by exactly one voice).
pub struct GateOff {
    pub synth_uid: u64,
    pub generation: u32,
    pub port: usize,
    pub channel: u8,
    pub mono: Option<u8>,
    pub poly: Vec<u8>,
    pub deadline: Instant,
    /// Manual-step cutoffs only apply while the synth is still paused: once
    /// the metronome drives it again, the playback owns its notes.
    pub skip_if_playing: bool,
}

/// A whole articulation (Note Offs of the previous notes + Note Ons of the
/// new ones) deferred by the per-synth note offset. The playback flags are
/// carried with it and only applied when the messages are sent, so an
/// articulation that gets cancelled never leaves the synth believing a note
/// is on when it never sounded.
pub struct GateArticulation {
    pub synth_uid: u64,
    pub generation: u32,
    pub port: usize,
    pub channel: u8,
    pub messages: Vec<NoteMessage>,
    pub state: ArticulationState,
    pub deadline: Instant,
    /// A manual step only applies while the synth is still paused.
    pub skip_if_playing: bool,
}

/// What the scheduler thread holds until its deadline.
enum GateEvent {
    Off(GateOff),
    Articulation(GateArticulation),
}

impl GateEvent {
    fn deadline(&self) -> Instant {
        match self {
            Self::Off(off) => off.deadline,
            Self::Articulation(articulation) => articulation.deadline,
        }
    }
}

/// Managed state holding the sender of the gate scheduler.
pub struct GateState {
    tx: Sender<GateEvent>,
}

impl GateState {
    /// Starts the scheduler thread and returns the managed state. The thread
    /// runs for the app's lifetime and blocks on the channel while idle.
    pub fn start(app: AppHandle) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("wysiwyl-gate".into())
            .spawn(move || run(app, rx))
            .expect("failed to spawn the gate scheduler thread");
        Self { tx }
    }

    /// Queues a Note Off for the scheduler. Never blocks.
    pub fn schedule(&self, off: GateOff) {
        let _ = self.tx.send(GateEvent::Off(off));
    }

    /// Queues a deferred articulation for the scheduler. Never blocks.
    pub fn schedule_articulation(&self, articulation: GateArticulation) {
        let _ = self.tx.send(GateEvent::Articulation(articulation));
    }
}

/// Smallest wait between two scheduler wakeups, so a deadline that is already
/// due cannot spin the loop.
const MIN_WAIT: Duration = Duration::from_millis(1);

/// How long before a deadline the channel wait stops: `recv_timeout` alone
/// carries the OS timer granularity (~1 ms) into every deferred Note Off,
/// which is audible on a short pizzicato gate. The last slice uses the same
/// hybrid wait as the metronome (`metronome::sleep_until`).
const WAKE_PRECISION: Duration = Duration::from_micros(500);

fn run(app: AppHandle, rx: Receiver<GateEvent>) {
    let mut pending: Vec<GateEvent> = Vec::new();
    loop {
        // Fire every gate whose deadline has passed.
        let now = Instant::now();
        let mut i = 0;
        while i < pending.len() {
            if pending[i].deadline() <= now {
                fire(&app, pending.swap_remove(i));
            } else {
                i += 1;
            }
        }

        // Wait until the earliest deadline, or a new gate, whichever comes
        // first. No pending gate: block until one arrives.
        let earliest = pending.iter().map(|g| g.deadline()).min();
        match earliest.map(|deadline| deadline.saturating_duration_since(Instant::now())) {
            Some(until_due) => {
                // Coarse wait on the channel, stopping a little before the
                // deadline so a gate arriving meanwhile is still picked up.
                let coarse = until_due.max(MIN_WAIT).saturating_sub(WAKE_PRECISION);
                if !coarse.is_zero() {
                    match rx.recv_timeout(coarse) {
                        Ok(event) => pending.push(event),
                        Err(RecvTimeoutError::Timeout) => {}
                        // The state was dropped (app shutting down): stop the thread
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                // Precise wait for the rest of the slice: the earliest
                // deadline may have moved (an event just arrived), and the
                // slice is bounded so a far deadline keeps the coarse wait.
                if let Some(deadline) = pending.iter().map(|g| g.deadline()).min() {
                    crate::metronome::sleep_until(deadline.min(Instant::now() + WAKE_PRECISION));
                }
            }
            None => match rx.recv() {
                Ok(event) => pending.push(event),
                Err(_) => return,
            },
        }
    }
}

/// Whether an event tagged with `generation` still applies to `synth`: a
/// newer articulation or a release bumped the generation, or a manual-step
/// event is now playing (the playback owns the notes again).
fn is_current(synth: &Synth, generation: u32, skip_if_playing: bool) -> bool {
    synth.playback.note_generation == generation && !(skip_if_playing && synth.playback.playing)
}

fn fire(app: &AppHandle, event: GateEvent) {
    let synth_state = app.state::<SynthState>();
    let midi_state = app.state::<MidiState>();

    let mut synths = synth_state.synths.lock_safe();
    match event {
        GateEvent::Off(off) => {
            let Some(synth) = synths.values_mut().find(|s| s.uid == off.synth_uid) else {
                return;
            };
            if !is_current(synth, off.generation, off.skip_if_playing) {
                return;
            }
            fire_off(&midi_state, synth, off);
        }
        GateEvent::Articulation(articulation) => {
            let Some(synth) = synths
                .values_mut()
                .find(|s| s.uid == articulation.synth_uid)
            else {
                return;
            };
            if !is_current(synth, articulation.generation, articulation.skip_if_playing) {
                return;
            }
            fire_articulation(&midi_state, synth, articulation);
        }
    }
}

/// Sends the captured Note Offs if the synth still articulates the same
/// generation (no newer note superseded it), then clears their flags. The
/// port and channel captured at scheduling time are used, so a routing
/// change in the meantime still releases the notes where they were sent
/// (a routing change releases the notes itself and bumps the generation,
/// so this is only a safety net).
fn fire_off(midi: &MidiState, synth: &mut Synth, off: GateOff) {
    if let Some(note) = off.mono {
        if synth.playback.note_is_on && synth.playback.note == note {
            midi.note_off(off.port, off.channel, note);
            synth.playback.note_is_on = false;
        }
    }
    for note in off.poly {
        if let Some(voice) = synth
            .playback
            .poly_voices
            .iter_mut()
            .find(|v| v.note_is_on && v.note == note)
        {
            midi.note_off(off.port, off.channel, note);
            voice.note_is_on = false;
        }
    }
}

/// Applies the deferred playback flags, then sends the messages in the order
/// they were planned (every Note Off before the Note Ons).
fn fire_articulation(midi: &MidiState, synth: &mut Synth, articulation: GateArticulation) {
    articulation.state.apply(&mut synth.playback);
    for message in articulation.messages {
        match message {
            NoteMessage::On { note, velocity } => {
                midi.note_on(articulation.port, articulation.channel, note, velocity);
            }
            NoteMessage::Off { note } => {
                midi.note_off(articulation.port, articulation.channel, note);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_event_is_dropped_once_the_generation_moves() {
        let mut synth = Synth::new(1);
        let generation = synth.playback.note_generation;
        assert!(is_current(&synth, generation, false));

        // A release (stop, rewind, panic, kill switch) bumps the generation:
        // every event captured before it is stale.
        synth.release_notes(&MidiState::default());
        assert!(!is_current(&synth, generation, false));
        assert!(is_current(&synth, synth.playback.note_generation, false));
    }

    #[test]
    fn a_manual_event_is_dropped_once_playback_starts() {
        let mut synth = Synth::new(1);
        let generation = synth.playback.note_generation;
        synth.playback.playing = true;
        assert!(!is_current(&synth, generation, true));
        // A metronome-driven event is not affected by this guard
        assert!(is_current(&synth, generation, false));
    }
}
