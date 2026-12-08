use crate::config::ConfigState;
use crate::error::{err, AppError};
use crate::locks::MutexExt;
use crate::metronome::{remapped_cursor, MetronomeState};
use crate::midi::{ProgramEvent, VolumeEvent};
use crate::state::{
    normalize_note_lengths, normalize_tempo_ratio, AccentLevel, ImageState, LaunchQuantize,
    MidiState, NoteLength, NoteMapping, PlayPattern, ProgramState, ReadingDirection, Scale, Synth,
    SynthMode, SynthPlaybackState, SynthState, SynthStateEvent, SynthView, Zone,
};
use crate::zone::normalize_zones;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use tauri::{AppHandle, Emitter, State};

// --- Existing SynthConfig / SynthEngine (pure pixel-processing logic) ---
// (unchanged, assumed to remain above or below in this file)

/// Builds the standard "synth not found" error, with the id as a parameter.
fn synth_not_found(id: u32) -> AppError {
    err("synth_not_found").with_param("id", id)
}

/// Sets a custom display name for a synthesizer. An empty (or
/// whitespace-only) name clears it, falling back to the default name.
#[tauri::command]
pub fn set_synth_name(id: u32, name: String, state: State<SynthState>) -> Result<(), AppError> {
    let trimmed = name.trim().to_string();
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.name = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// First MIDI channel (0–15) not used by any synth of the stack, or 0
/// (channel 1) when every channel is taken. Channels are considered across
/// every synth, whatever their MIDI port.
fn first_free_channel(synths: &HashMap<u32, Synth>) -> u8 {
    let used: HashSet<u8> = synths.values().map(|s| s.config.channel).collect();
    (0u8..16).find(|c| !used.contains(c)).unwrap_or(0)
}

/// Creates a synthesizer from the default-synth template of the global
/// configuration, and returns its full initial state so the frontend can
/// reflect it. The new synth is given its own MIDI channel: the first one
/// (1–16) not already used by the stack, or channel 1 when they are all
/// taken — the template's channel is ignored.
#[tauri::command]
pub fn add_synth(
    config_state: State<ConfigState>,
    state: State<SynthState>,
) -> Result<SynthView, AppError> {
    let (template, numerator) = {
        let config = config_state.config.lock_safe();
        (
            config.default_synth.clone(),
            config.time_signature.numerator(),
        )
    };

    let mut next_id = state.next_id.lock_safe();
    let id = *next_id;
    *next_id = next_id.wrapping_add(1).max(1);
    drop(next_id);

    // The display number comes from its own counter (see
    // `Synth::display_number`): it survives renumbering and is never
    // reused after a removal
    let display_number = {
        let mut next = state.next_display_number.lock_safe();
        let n = *next;
        *next = next.wrapping_add(1).max(1);
        n
    };

    let mut synth = template.to_synth(id);
    synth.display_number = display_number;
    // The template (config file or default) may predate a numerator change:
    // normalize its play pattern against the current N.
    synth.config.play_pattern = synth.config.play_pattern.normalized_for(numerator);
    {
        let mut synths = state.synths.lock_safe();
        synth.config.channel = first_free_channel(&synths);
        synths.insert(id, synth.clone());
    }

    Ok(SynthView::from(&synth))
}

/// Copies `from`'s configuration onto `to`, keeping `to`'s MIDI routing
/// (`midi_port` and `channel`): the target keeps driving the same instrument
/// on the same channel, only its sound/behaviour parameters are replaced.
/// The cached pixel sequence is dropped (the reading direction and the
/// sorted-reading flag are part of the configuration). Pure over the synth
/// map, so it is unit-tested without the Tauri state.
pub fn copy_config_between(
    synths: &mut HashMap<u32, Synth>,
    from: u32,
    to: u32,
) -> Result<(), AppError> {
    let mut config = synths
        .get(&from)
        .ok_or_else(|| synth_not_found(from))?
        .config
        .clone();
    let target = synths.get_mut(&to).ok_or_else(|| synth_not_found(to))?;
    config.midi_port = target.config.midi_port;
    config.channel = target.config.channel;
    target.config = config;
    target.invalidate_sequence();
    Ok(())
}

/// Copies another synthesizer's parameters onto this one (the "Copy
/// parameters from…" menu action). The target's MIDI port and channel are
/// preserved; everything else (mode, ranges, note lengths,
/// loop, direction, scale, volume, quantize…) is taken from the source.
/// Returns the updated view so the UI can reflect it.
#[tauri::command]
pub fn copy_synth_params(
    from_id: u32,
    to_id: u32,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<SynthView, AppError> {
    let mut synths = state.synths.lock_safe();
    // The mode, articulation or enabled voices may change under the
    // target's sounding notes: release them first (the next step
    // re-articulates with the new parameters)
    synths
        .get_mut(&to_id)
        .ok_or_else(|| synth_not_found(to_id))?
        .release_notes(&midi_state);
    copy_config_between(&mut synths, from_id, to_id)?;
    let target = synths.get(&to_id).ok_or_else(|| synth_not_found(to_id))?;
    Ok(SynthView::from(target))
}

/// Removes a synthesizer, first releasing every note it is sounding (and
/// cancelling its deferred Note Offs), so a removal never leaves a stuck
/// note — whatever the caller did before.
#[tauri::command]
pub fn remove_synth(id: u32, state: State<SynthState>, midi_state: State<MidiState>) {
    if let Some(mut synth) = state.synths.lock_safe().remove(&id) {
        synth.stop_playback(&midi_state);
    }
}

/// Reassigns the synthesizers' ids 1..N following the given display order
/// (the complete list of the current ids, top to bottom of the stack), so a
/// synth's id always matches its position: external MIDI controllers will
/// address the synths by this number. `next_id` is reset to N+1 so the next
/// created synth continues the sequence.
pub fn renumber_synths(
    synths: &mut HashMap<u32, Synth>,
    next_id: &mut u32,
    order: &[u32],
) -> Result<(), AppError> {
    let count = synths.len();
    if order.len() != count
        || order.iter().collect::<HashSet<_>>().len() != count
        || order.iter().any(|id| !synths.contains_key(id))
    {
        return Err(err("synth_order_mismatch"));
    }

    let mut ordered = Vec::with_capacity(count);
    for id in order {
        ordered.push(synths.remove(id).unwrap());
    }
    for (index, mut synth) in ordered.into_iter().enumerate() {
        synth.id = index as u32 + 1;
        synths.insert(synth.id, synth);
    }
    *next_id = count as u32 + 1;
    Ok(())
}

/// Applies the display order given by the frontend (the ids of the synth
/// cards, top to bottom) and renumbers the ids 1..N accordingly. Called
/// after every change in the stack's composition or order.
#[tauri::command]
pub fn set_synth_order(order: Vec<u32>, state: State<SynthState>) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    let mut next_id = state.next_id.lock_safe();
    renumber_synths(&mut synths, &mut next_id, &order)
}

/// Puts a synth's playhead back at the start of its sequence: the pixel
/// cursor, the deferred one-shot end, the tempo accumulator and the play
/// pattern index. Pure, so the rewind's counters are unit-tested.
pub fn rewind_synth(synth: &mut Synth) {
    synth.playback.cursor = 0;
    synth.playback.end_pending = false;
    synth.playback.tempo_accumulator = 0.0;
    synth.playback.pattern_step = 0;
}

#[tauri::command]
pub fn reset_synth_cursor(id: u32, state: State<SynthState>) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            rewind_synth(synth);
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Arms a synthesizer for its launch gate, honoring the global launch
/// quantization: `Off` starts immediately (on the metronome's next wake),
/// `Beat`/`Bar` arm it until the next beat / downbeat. The first pixel is
/// always played by the launch gate, never here. Shared by `start_synth`
/// and the grouped scene launch so the two paths cannot diverge.
fn arm_synth_playback(synth: &mut Synth, mode: LaunchQuantize) -> SynthPlaybackState {
    synth.playback.start_pending = true;
    synth.playback.playing = mode == LaunchQuantize::Off;
    synth.playback.armed = mode != LaunchQuantize::Off;
    // A new launch cancels a deferred scene change stop.
    synth.playback.stop_pending = false;
    // Clear a deferred end-of-sequence stop (a one-shot synth that
    // finished, or a manual step to the end) so the restart plays.
    // The cursor is preserved: playback resumes where it stopped.
    synth.playback.end_pending = false;
    // The play pattern restarts from its first step on every play, like the
    // other read counters (the pixel cursor itself resumes where it stopped).
    synth.playback.pattern_step = 0;
    synth.playback_state()
}

/// The actions a scene launch applies to the current stack. Computed from
/// one immutable snapshot so the command can arm every selected synth and
/// schedule the stop of the others under the same lock (and therefore on
/// the same metronome wake).
#[derive(Debug, Default, PartialEq, Eq)]
struct SceneLaunchPlan {
    /// Stopped selected synths to arm.
    started: Vec<u32>,
    /// Unselected synths to stop immediately (armed ones, or every playing
    /// one when the quantization is Off).
    stopped: Vec<u32>,
    /// Unselected playing synths that finish the current beat / bar and
    /// stop on the next launch boundary.
    stop_pending: Vec<u32>,
}

/// Computes the scene launch actions. An armed synth that leaves the scene
/// has not played a beat yet, so it is cancelled immediately; a playing one
/// waits for the next launch boundary unless the quantization is Off.
fn scene_launch_plan(
    synths: &HashMap<u32, Synth>,
    ids: &[u32],
    mode: LaunchQuantize,
) -> SceneLaunchPlan {
    let selected: HashSet<u32> = ids.iter().copied().collect();
    let mut ordered: Vec<&Synth> = synths.values().collect();
    // HashMap iteration is arbitrary; sorting keeps the returned plan (and
    // the emitted event order) deterministic for tests and diagnostics.
    ordered.sort_by_key(|synth| synth.id);

    let mut plan = SceneLaunchPlan::default();
    for synth in ordered {
        if selected.contains(&synth.id) {
            if !synth.playback.start_pending && !synth.playback.playing && !synth.playback.armed {
                plan.started.push(synth.id);
            }
        } else if synth.playback.start_pending {
            // Armed but not playing: no beat is in progress to finish.
            plan.stopped.push(synth.id);
        } else if synth.playback.playing {
            if mode == LaunchQuantize::Off {
                plan.stopped.push(synth.id);
            } else {
                plan.stop_pending.push(synth.id);
            }
        }
    }
    plan
}

/// Result of a grouped scene launch, for the frontend's metronome bookkeeping.
/// `stop_pending` synths are still playing: the metronome must keep running
/// until their boundary arrives (they then emit `synth-stopped`).
#[derive(Serialize, Debug)]
pub struct SceneLaunchResult {
    pub started: Vec<u32>,
    pub stopped: Vec<u32>,
    pub stop_pending: Vec<u32>,
}

/// Actions of the active scene's stop button: only the scene's own synths are
/// affected (another engaged scene may still be playing).
#[derive(Debug, Default, PartialEq, Eq)]
struct SceneStopPlan {
    /// Armed synths cancelled immediately, and playing ones stopped at once
    /// when the quantization is Off.
    stopped: Vec<u32>,
    /// Playing synths that finish the current beat / bar before stopping.
    stop_pending: Vec<u32>,
}

/// Computes the stop actions for a set of synths, with the same boundary rule
/// as a scene change. An armed synth has no beat in progress and is cancelled
/// at once.
fn scene_stop_plan(
    synths: &HashMap<u32, Synth>,
    ids: &[u32],
    mode: LaunchQuantize,
) -> SceneStopPlan {
    let selected: HashSet<u32> = ids.iter().copied().collect();
    let mut ordered: Vec<&Synth> = synths.values().collect();
    ordered.sort_by_key(|synth| synth.id);

    let mut plan = SceneStopPlan::default();
    for synth in ordered {
        if !selected.contains(&synth.id) {
            continue;
        }
        if synth.playback.start_pending || synth.playback.armed {
            plan.stopped.push(synth.id);
        } else if synth.playback.playing {
            if mode == LaunchQuantize::Off {
                plan.stopped.push(synth.id);
            } else {
                plan.stop_pending.push(synth.id);
            }
        }
    }
    plan
}

/// Result of stopping one scene, for the frontend's metronome bookkeeping.
/// `stop_pending` synths are still playing until their next boundary.
#[derive(Serialize, Debug)]
pub struct SceneStopResult {
    pub stopped: Vec<u32>,
    pub stop_pending: Vec<u32>,
}

/// Starts a synthesizer, honoring the global launch quantization: `Off`
/// plays on the metronome's next wake (immediate), while `Beat`/`Bar` arm
/// the synth, which the metronome thread releases on the next beat / downbeat
/// (see `should_launch`). Either way the first pixel is played by the launch
/// gate, not here. The resulting state is pushed to the UI through
/// `synth-state` (armed = blinking play button).
#[tauri::command]
pub fn start_synth(
    id: u32,
    app: AppHandle,
    metronome: State<'_, MetronomeState>,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<(), AppError> {
    let mode = metronome.launch_quantize();
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            let playback_state = arm_synth_playback(synth, mode);
            // Reassert the channel volume so the instrument matches the
            // synth's setting even if it was reconnected or reset meanwhile
            midi_state.send_channel_volume(
                synth.config.midi_port,
                synth.config.channel,
                synth.config.volume,
            );
            let _ = app.emit(
                "synth-state",
                SynthStateEvent {
                    id,
                    state: playback_state,
                },
            );
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Launches a scene: every selected synth starts (or keeps playing) while
/// every other synth leaves the scene. Selected synths are armed together
/// under one lock with one launch-quantization snapshot, so they start on
/// the same beat / bar. Unselected playing synths keep playing until that
/// same boundary before stopping (Off stops them immediately).
///
/// Unlike the individual `start_synth` / `stop_synth` commands, this is the
/// only command that schedules a quantized stop; the kill switch, the global
/// stop button and single-synth stops stay immediate.
#[tauri::command]
pub fn launch_scene(
    ids: Vec<u32>,
    app: AppHandle,
    metronome: State<'_, MetronomeState>,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<SceneLaunchResult, AppError> {
    let mode = metronome.launch_quantize();
    let mut events = Vec::new();
    let result;

    {
        let mut synths = state.synths.lock_safe();
        let plan = scene_launch_plan(&synths, &ids, mode);
        let selected: HashSet<u32> = ids.iter().copied().collect();
        let started: HashSet<u32> = plan.started.iter().copied().collect();
        let stopped: HashSet<u32> = plan.stopped.iter().copied().collect();
        let stop_pending: HashSet<u32> = plan.stop_pending.iter().copied().collect();

        for synth in synths.values_mut() {
            if started.contains(&synth.id) {
                let playback_state = arm_synth_playback(synth, mode);
                midi_state.send_channel_volume(
                    synth.config.midi_port,
                    synth.config.channel,
                    synth.config.volume,
                );
                events.push((synth.id, playback_state));
            } else if stopped.contains(&synth.id) {
                synth.stop_playback(&midi_state);
                events.push((synth.id, SynthPlaybackState::Stopped));
            } else if stop_pending.contains(&synth.id) {
                synth.playback.stop_pending = true;
            } else if selected.contains(&synth.id) {
                // A synth that stays in the scene cancels a stop scheduled
                // by an earlier scene change.
                synth.playback.stop_pending = false;
            }
        }

        result = SceneLaunchResult {
            started: plan.started,
            stopped: plan.stopped,
            stop_pending: plan.stop_pending,
        };
    }

    for (id, playback_state) in events {
        let _ = app.emit(
            "synth-state",
            SynthStateEvent {
                id,
                state: playback_state,
            },
        );
    }
    Ok(result)
}

/// Stops the synths of one scene only, for the active scene's stop button.
/// The other synths (including those of another engaged scene) are left
/// untouched. Like a scene change, armed synths cancel at once and playing
/// ones finish the current beat / bar before stopping (Off stops them
/// immediately). The individual `stop_synth` command remains immediate.
#[tauri::command]
pub fn stop_scene(
    ids: Vec<u32>,
    app: AppHandle,
    metronome: State<'_, MetronomeState>,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<SceneStopResult, AppError> {
    let mode = metronome.launch_quantize();
    let mut events = Vec::new();
    let result;

    {
        let mut synths = state.synths.lock_safe();
        let plan = scene_stop_plan(&synths, &ids, mode);
        let stopped: HashSet<u32> = plan.stopped.iter().copied().collect();
        let stop_pending: HashSet<u32> = plan.stop_pending.iter().copied().collect();

        for synth in synths.values_mut() {
            if stopped.contains(&synth.id) {
                synth.stop_playback(&midi_state);
                events.push((synth.id, SynthPlaybackState::Stopped));
            } else if stop_pending.contains(&synth.id) {
                synth.playback.stop_pending = true;
            }
        }

        result = SceneStopResult {
            stopped: plan.stopped,
            stop_pending: plan.stop_pending,
        };
    }

    for (id, playback_state) in events {
        let _ = app.emit(
            "synth-state",
            SynthStateEvent {
                id,
                state: playback_state,
            },
        );
    }
    Ok(result)
}

/// Stops a synthesizer immediately, cancelling an armed launch too, and
/// pushes the resulting stopped state to the UI.
#[tauri::command]
pub fn stop_synth(
    id: u32,
    app: AppHandle,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    let synth = synths.get_mut(&id).ok_or_else(|| synth_not_found(id))?;
    synth.stop_playback(&midi_state);
    let _ = app.emit(
        "synth-state",
        SynthStateEvent {
            id,
            state: SynthPlaybackState::Stopped,
        },
    );
    Ok(())
}

/// Body of the kill switch: stops every synthesizer and immediately turns
/// off all sounding notes (mono + polyphonic voices), then sends All Sound
/// Off (CC 120) and All Notes Off (CC 123) on every channel of every output
/// port in use — so even a note the app lost track of (a device
/// reconnected, an earlier failed send) is silenced. The note generation
/// is bumped so pending delayed Note Offs cancel themselves.
///
/// Shared by the `panic_all` command and the app-exit hook: quitting the
/// app (or restarting it for an update) must never leave a note ringing on
/// a device that does not reset on port close.
pub fn panic_all_state(state: &SynthState, midi_state: &MidiState) {
    let mut ports: Vec<usize> = Vec::new();
    {
        let mut synths = state.synths.lock_safe();
        for synth in synths.values_mut() {
            synth.stop_playback(midi_state);
            if !ports.contains(&synth.config.midi_port) {
                ports.push(synth.config.midi_port);
            }
        }
    }
    // Outside the synth lock: 32 messages per port
    for port in ports {
        midi_state.all_notes_off(port);
    }
}

/// Kill switch: stops every synthesizer (armed ones included) and silences
/// every note (see [`panic_all_state`]). Pushes the stopped state of every
/// synth to the UI so no card is left shown as armed or playing.
#[tauri::command]
pub fn panic_all(app: AppHandle, state: State<SynthState>, midi_state: State<MidiState>) {
    let ids: Vec<u32> = state.synths.lock_safe().keys().copied().collect();
    panic_all_state(&state, &midi_state);
    for id in ids {
        let _ = app.emit(
            "synth-state",
            SynthStateEvent {
                id,
                state: SynthPlaybackState::Stopped,
            },
        );
    }
}

/// Empties the synth stack (opening an image starts a new document):
/// releases every note, drops every synth and restarts the id and
/// display-number counters, so a fresh stack numbers from 1 again. The
/// frontend removes the cards and clears its own per-synth state; it calls
/// `panic_all` first so nothing keeps playing while the stack is dropped.
#[tauri::command]
pub fn clear_synths(state: State<SynthState>, midi_state: State<MidiState>) {
    let mut synths = state.synths.lock_safe();
    for synth in synths.values_mut() {
        synth.stop_playback(&midi_state);
    }
    synths.clear();
    drop(synths);
    *state.next_id.lock_safe() = 1;
    *state.next_display_number.lock_safe() = 1;
}

/// Playback state of a synthesizer ("stopped", "armed" or "playing"), used
/// by the UI to decide between starting, cancelling the launch and stopping.
#[tauri::command]
pub fn synth_playback_state(id: u32, state: State<SynthState>) -> SynthPlaybackState {
    state
        .synths
        .lock_safe()
        .get(&id)
        .map(|s| s.playback_state())
        .unwrap_or(SynthPlaybackState::Stopped)
}

/// Sets the synth's MIDI channel (0-15). The notes sounding on the old
/// channel are released first: once the channel changed, nothing would
/// ever turn them off.
#[tauri::command]
pub fn set_synth_channel(
    id: u32,
    channel: u8,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<(), AppError> {
    let clamped = channel.min(15);
    let mut synths = state.synths.lock_safe();
    let synth = synths.get_mut(&id).ok_or_else(|| synth_not_found(id))?;
    if synth.config.channel != clamped {
        synth.release_notes(&midi_state);
        synth.config.channel = clamped;
    }
    Ok(())
}

/// Sets the MIDI output port a synthesizer sends its notes to (see
/// `list_midi_ports`). The connection is opened lazily on first use.
/// When the port actually changes and the synth's channel has a known
/// program, that Bank Select + Program Change is re-sent on the newly
/// selected port, so the same sound stays selected on the new instrument.
#[tauri::command]
pub fn set_synth_midi_port(
    id: u32,
    port: usize,
    app: AppHandle,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<(), AppError> {
    let (old_port, channel) = {
        let mut synths = state.synths.lock_safe();
        let synth = synths.get_mut(&id).ok_or_else(|| synth_not_found(id))?;
        let old_port = synth.config.midi_port;
        let channel = synth.config.channel;
        if old_port != port {
            // Turn off any sounding note on the old port first, to avoid a
            // stuck note on the device it is connected to.
            synth.release_notes(&midi_state);
            synth.config.midi_port = port;
        }
        (old_port, channel)
    };
    if old_port != port {
        // Carry the selected sound over to the new instrument: the program
        // known for the synth's channel is re-sent on the newly selected
        // port (with its bank, when known), and every synth now on that
        // (port, channel) is told through `midi-program`.
        let program = midi_state
            .known_programs
            .lock_safe()
            .get(&(old_port, channel))
            .copied()
            .filter(|p| p.is_known());
        if let Some(program) = program {
            let updated = midi_state.send_program_change(
                port,
                channel,
                program.program,
                program.bank_msb,
                program.bank_lsb,
            );
            let _ = app.emit(
                "midi-program",
                ProgramEvent {
                    port,
                    channel,
                    program: updated,
                },
            );
        }
    }
    Ok(())
}

/// Sends the bank (letters A–P in the UI) and program selection of the
/// synth on its output port and channel, records it as the channel's
/// known program, and returns the resulting state for the frontend.
/// Every part is optional: the UI sends the full selection, `None` leaves
/// that part untouched on the instrument.
#[tauri::command]
pub fn set_synth_program(
    id: u32,
    program: Option<u8>,
    bank_msb: Option<u8>,
    bank_lsb: Option<u8>,
    midi: State<MidiState>,
    state: State<SynthState>,
) -> Result<ProgramState, AppError> {
    let (port, channel) = {
        let synths = state.synths.lock_safe();
        let synth = synths.get(&id).ok_or_else(|| synth_not_found(id))?;
        (synth.config.midi_port, synth.config.channel)
    };
    Ok(midi.send_program_change(port, channel, program, bank_msb, bank_lsb))
}

/// Sets the synth's channel volume as a raw MIDI value (0–127) and
/// immediately sends it as MIDI CC 7 on its output port and channel.
/// Caveat: CC 7 addresses the channel, so synths sharing the same
/// (port, channel) override each other — the last setting sent wins.
/// Because they share the physical channel volume, every synth on that
/// (port, channel) adopts the new value, and a `midi-volume` event lets
/// the frontend mirror it on all of them.
#[tauri::command]
pub fn set_synth_volume(
    id: u32,
    volume: u8,
    app: AppHandle,
    state: State<SynthState>,
    midi: State<MidiState>,
) -> Result<(), AppError> {
    let volume = volume.min(127);
    let (port, channel) = {
        let mut synths = state.synths.lock_safe();
        let (port, channel) = match synths.get(&id) {
            Some(synth) => (synth.config.midi_port, synth.config.channel),
            None => return Err(synth_not_found(id)),
        };
        // CC 7 addresses the (port, channel): every synth on that pair
        // shares the same channel volume, so update them all.
        for synth in synths.values_mut() {
            if synth.config.midi_port == port && synth.config.channel == channel {
                synth.config.volume = volume;
            }
        }
        (port, channel)
    };
    midi.send_channel_volume(port, channel, volume);
    let _ = app.emit(
        "midi-volume",
        VolumeEvent {
            port,
            channel,
            volume,
        },
    );
    Ok(())
}

/// Toggles the velocity mapping mode: relative (rescaled onto the
/// [min, max] range) or clamp (native 1–127 mapping, values outside the
/// range brought to the nearest bound).
#[tauri::command]
pub fn set_synth_velocity_relative(
    id: u32,
    enabled: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.velocity_relative = enabled;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_velocity_range(
    id: u32,
    velocity_min: u8,
    velocity_max: u8,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            // Keep a usable range: min below 127, max between min and 127
            synth.config.velocity_min = velocity_min.min(126);
            synth.config.velocity_max = velocity_max.clamp(synth.config.velocity_min, 127);
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_tempo(id: u32, tempo: f64, state: State<SynthState>) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.tempo_ratio = normalize_tempo_ratio(tempo);
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Enables the master-tempo quantize: the synth's step grid is realigned on
/// the master grid. The resync period is derived from the time signature (the
/// bar rounded up to a multiple of the ratio's cycle) and the step rate is
/// snapped to the exact fraction dividing that period, so the period's steps
/// are evenly spaced and a step lands on every boundary (see `metronome`).
#[tauri::command]
pub fn set_synth_quantize(
    id: u32,
    enabled: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.quantize = enabled;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Enables the chance: each step has `chance_probability` % of being played
/// and is otherwise silenced (a rest). The draw is re-rolled on every step,
/// so a looping sequence differs from one pass to the next (see `metronome`).
#[tauri::command]
pub fn set_synth_chance(id: u32, enabled: bool, state: State<SynthState>) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.chance = enabled;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Sets the chance's play probability, in percent (1-100; 100 = every step
/// is played).
#[tauri::command]
pub fn set_synth_chance_probability(
    id: u32,
    probability: u8,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.chance_probability = probability.clamp(1, 100);
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_loop(
    id: u32,
    loop_enabled: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.loop_enabled = loop_enabled;
            // Loop and back-and-forth are mutually exclusive
            if loop_enabled {
                synth.config.back_and_forth = false;
                synth.playback.end_pending = false;
            }
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Enables the back-and-forth (ping-pong) playback: the playhead bounces
/// between the bounds of the pixel sequence. Mutually exclusive with the
/// loop.
#[tauri::command]
pub fn set_synth_back_n_forth(
    id: u32,
    enabled: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.back_and_forth = enabled;
            if enabled {
                synth.config.loop_enabled = false;
                synth.playback.end_pending = false;
            }
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Sets the direction in which the pixel sequence is read. The playhead
/// stays on the pixel it is playing: its index is remapped into the newly
/// ordered sequence (restarts at 0 when no image is loaded or the pixel
/// cannot be found in the new sequence).
#[tauri::command]
pub fn set_synth_reading_direction(
    id: u32,
    direction: ReadingDirection,
    state: State<SynthState>,
    image_state: State<ImageState>,
) -> Result<(), AppError> {
    // Image then synths, in the mandated order (see locks.rs).
    crate::locks::with_locked_synth(&image_state, &state, id, |synth, image| {
        // The sequence order changes: remap the playhead onto the same
        // pixel so the reading continues where it is
        let mut cursor = 0;
        if let Some(img) = image {
            cursor = remapped_cursor(
                synth,
                &synth.zones,
                &synth.zones,
                synth.config.sorted_reading,
                synth.config.sorted_reading,
                synth.config.reading_direction,
                direction,
                img.width() as usize,
                img.height() as usize,
            );
        }

        synth.config.reading_direction = direction;
        synth.invalidate_sequence();
        synth.playback.cursor = cursor;
        // A stale end_pending from the old sequence would stop a playing
        // synth on its next tick
        synth.playback.end_pending = false;
    })
}

#[tauri::command]
pub fn set_synth_mode(
    id: u32,
    mode: SynthMode,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            if synth.config.mode == mode {
                return Ok(());
            }
            // Turn off all currently sounding notes before switching modes,
            // to avoid stuck notes when toggling.
            synth.release_notes(&midi_state);
            synth.config.mode = mode;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_note_lengths(
    id: u32,
    lengths: Vec<NoteLength>,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.note_lengths = normalize_note_lengths(&lengths);
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_note_length_reversed(
    id: u32,
    reversed: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.note_length_reversed = reversed;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Switches the enabled note lengths between binary subdivisions (their
/// nominal values) and ternary ones (triplets: 3 in the time of 2, i.e.
/// each length is multiplied by 2/3).
#[tauri::command]
pub fn set_synth_note_length_ternary(
    id: u32,
    ternary: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.note_length_ternary = ternary;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Toggles the note articulation: sustained (each note holds its full
/// length, the Note Off arriving with the next note) or pizzicato (the
/// Note Off is sent right after the Note On, the instrument's natural
/// decay shaping the tail). Disabling the sustain immediately releases
/// any currently sounding note, so a note already holding under the
/// previous setting doesn't keep ringing until the next step.
#[tauri::command]
pub fn set_synth_note_sustain(
    id: u32,
    sustain: bool,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            if synth.config.note_sustain != sustain {
                // Either way the sounding notes are released: turning the
                // sustain off must not let a held note ring on, and turning
                // it on must not leave a gated pizzicato note (whose Note
                // Off is now cancelled) held forever. The generation bump
                // inside cancels the stale gates.
                synth.release_notes(&midi_state);
            }
            synth.config.note_sustain = sustain;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Toggles the legato tie: when on, consecutive pixels of the same pitch
/// are tied into one held note instead of being re-articulated on every
/// step. Only meaningful with the sustain on (pizzicato plucks each note)
/// and with note lengths enabled; a pitch change always re-articulates.
/// No note is released here: the change only affects the next steps.
#[tauri::command]
pub fn set_synth_note_legato(
    id: u32,
    legato: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.note_legato = legato;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Sets the MIDI note range filters: one triplet of toggles (bass, medium,
/// treble) for the monophonic note, and one per R/G/B voice in polyphonic
/// mode. All toggles off = full 0–127 range.
#[tauri::command]
pub fn set_synth_note_ranges(
    id: u32,
    mono: [bool; 3],
    voices: [[bool; 3]; 3],
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.mono_note_range = mono;
            synth.config.voice_note_ranges = voices;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Sets the scale the synth's notes are quantized to, and its tonic
/// (a pitch class 0–11, 0 = C). The scale is shared by the monophonic
/// note and every polyphonic voice. A scale holding all twelve semitones
/// disables quantization.
#[tauri::command]
pub fn set_synth_scale(
    id: u32,
    scale: Scale,
    root: u8,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.scale = scale.sanitized();
            synth.config.scale_root = root % 12;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_hue_shift(
    id: u32,
    hue_shift: u16,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.hue_shift = hue_shift.min(360);
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Sets the monophonic hue-to-note mapping: the historical linear sweep, or
/// the sector mapping with its octaves ascending or descending.
#[tauri::command]
pub fn set_synth_note_mapping(
    id: u32,
    mapping: NoteMapping,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.note_mapping = mapping;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_channel_enabled(
    id: u32,
    channel_index: usize,
    enabled: bool,
    state: State<SynthState>,
    midi_state: State<MidiState>,
) -> Result<(), AppError> {
    if channel_index > 2 {
        return Err(err("invalid_channel_index"));
    }
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.config.channel_enabled[channel_index] = enabled;
            // If disabling a channel whose voice is still sounding, turn it
            // off immediately — unless another voice also sounds that
            // pitch (a pitch shared by several voices is played once).
            if !enabled {
                let note = synth.playback.poly_voices[channel_index].note;
                let shared = synth
                    .playback
                    .poly_voices
                    .iter()
                    .enumerate()
                    .any(|(i, v)| i != channel_index && v.note_is_on && v.note == note);
                let voice = &mut synth.playback.poly_voices[channel_index];
                if voice.note_is_on && !shared {
                    midi_state.note_off(synth.config.midi_port, synth.config.channel, voice.note);
                }
                voice.note_is_on = false;
            }
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

#[tauri::command]
pub fn set_synth_zones(
    id: u32,
    zones: Vec<Zone>,
    state: State<SynthState>,
    image_state: State<ImageState>,
) -> Result<(), AppError> {
    let zones = normalize_zones(zones)?;
    // Image then synths, in the mandated order (see locks.rs).
    crate::locks::with_locked_synth(&image_state, &state, id, |synth, image| {
        // Keep the playhead on the same pixel across zone edits (instead of
        // restarting at the beginning): the flat sequence index has no meaning
        // in the new sequence, but the pixel it points to usually still exists
        // — find it back in the new sequence. When it has been deselected,
        // the reading continues on the next still-selected pixel of the old
        // reading order, and only restarts at 0 when nothing of the old
        // sequence survives (zones emptied, whole selection replaced).
        let mut cursor = 0;
        if let Some(img) = image {
            cursor = remapped_cursor(
                synth,
                &synth.zones,
                &zones,
                synth.config.sorted_reading,
                synth.config.sorted_reading,
                synth.config.reading_direction,
                synth.config.reading_direction,
                img.width() as usize,
                img.height() as usize,
            );
        }

        synth.zones = zones;
        synth.invalidate_sequence();
        synth.playback.cursor = cursor;
        // A stale end_pending from the old sequence would stop a playing
        // synth on its next tick
        synth.playback.end_pending = false;
    })
}

/// Sets the manual silence zones of a synthesizer: selected pixels inside
/// these rectangles are muted by hand (rests). Unlike set_synth_zones,
/// the playback sequence is unchanged — the playhead still travels over
/// the silent pixels — so there is no cursor remapping and no end_pending
/// reset to do.
#[tauri::command]
pub fn set_synth_mute_zones(
    id: u32,
    zones: Vec<Zone>,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let zones = normalize_zones(zones)?;
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            synth.mute_zones = zones;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// The muted cells of a zone list, as (col, row) pairs, sorted.
fn muted_cells(zones: &[Zone]) -> Vec<[u32; 2]> {
    let mut cells: Vec<[u32; 2]> = zones
        .iter()
        .flat_map(|z| z.runs.iter())
        .flat_map(|r| ((r.x0)..=(r.x1)).map(move |x| [x, r.y]))
        .collect();
    cells.sort_unstable();
    cells.dedup();
    cells
}

/// Applies a 16-step silence pattern to a pixel sequence starting at the
/// sequence index `start`, merged onto `base_mutes` (a set of pixel
/// indices). A `true` step mutes the pixel, a `false` step unmutes it
/// (the pattern overwrites the state of every covered pixel).
///
/// With `repeat` the pattern tiles across the whole sequence, wrapping
/// around `start`; otherwise a single pass is applied and the sweep stops
/// at the end of the sequence (it never wraps back). Pure, so the
/// placement is unit tested without any image or synth state.
fn apply_silence_pattern(
    sequence: &[usize],
    start: usize,
    steps: &[bool; 16],
    repeat: bool,
    base_mutes: &HashSet<usize>,
) -> HashSet<usize> {
    let mut muted = base_mutes.clone();
    let len = sequence.len();
    if len == 0 || start >= len {
        return muted;
    }
    let count = if repeat {
        len
    } else {
        steps.len().min(len - start)
    };
    for k in 0..count {
        let pixel = if repeat {
            sequence[(start + k) % len]
        } else {
            sequence[start + k]
        };
        if steps[k % steps.len()] {
            muted.insert(pixel);
        } else {
            muted.remove(&pixel);
        }
    }
    muted
}

/// Stamps the silence pattern into the zone containing (col, row) and
/// returns the resulting set of muted pixel indices, merged onto
/// `base_mutes`. The pattern is confined to that zone: its pixels are
/// read in the synth's reading direction, and the sweep never crosses
/// into another zone. Without `repeat` it is applied once from the
/// clicked pixel and stops at the end of the zone; with `repeat` it tiles
/// across the whole zone, wrapping around the clicked pixel. A click
/// outside every zone leaves `base_mutes` untouched. Pure, so the
/// zone-bounded placement is unit tested without any image.
#[allow(clippy::too_many_arguments)] // flat by design: the pixel context is threaded explicitly
fn silence_pattern_cells(
    zones: &[Zone],
    width: usize,
    height: usize,
    direction: ReadingDirection,
    sorted: bool,
    col: u32,
    row: u32,
    steps: &[bool; 16],
    repeat: bool,
    base_mutes: &HashSet<usize>,
) -> HashSet<usize> {
    // Zones are disjoint connected components: at most one contains the
    // clicked pixel.
    let Some(zone) = zones.iter().find(|z| z.contains(col, row)) else {
        return base_mutes.clone();
    };
    // The sequence of that zone alone: the pattern is bounded to it and
    // never bleeds into the neighbouring zones.
    let sequence = crate::metronome::build_pixel_sequence(
        std::slice::from_ref(zone),
        width,
        height,
        direction,
        sorted,
    );
    let target = row as usize * width + col as usize;
    let Some(start) = sequence.iter().position(|&p| p == target) else {
        return base_mutes.clone();
    };
    apply_silence_pattern(&sequence, start, steps, repeat, base_mutes)
}

/// Stores the synth's 16-step silence pattern and its repeat flag. The
/// pattern is normalized to exactly 16 steps (missing steps read as
/// "play"); the flag tiles the pattern across a whole zone when set.
#[tauri::command]
pub fn set_synth_silence_pattern(
    id: u32,
    steps: Vec<bool>,
    repeat: bool,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            let mut pattern = [false; 16];
            for (i, &step) in steps.iter().take(16).enumerate() {
                pattern[i] = step;
            }
            synth.config.silence_pattern = pattern;
            synth.config.silence_pattern_repeat = repeat;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Stores the synth's per-measure accent: whether it is applied and its
/// pattern, one level per beat unit of the bar (read in the global time
/// signature's order, slot 0 = downbeat). The pattern is normalized to
/// exactly 16 slots (missing steps read as "off", i.e. no accent).
#[tauri::command]
pub fn set_synth_accent(
    id: u32,
    enabled: bool,
    pattern: Vec<AccentLevel>,
    state: State<SynthState>,
) -> Result<(), AppError> {
    let mut synths = state.synths.lock_safe();
    match synths.get_mut(&id) {
        Some(synth) => {
            let mut levels = [AccentLevel::Off; 16];
            for (i, &level) in pattern.iter().take(16).enumerate() {
                levels[i] = level;
            }
            synth.config.accent_enabled = enabled;
            synth.config.accent_pattern = levels;
            Ok(())
        }
        None => Err(synth_not_found(id)),
    }
}

/// Validates a play-pattern update against the current time signature:
/// non-empty, at most 16 steps, a whole number of N-step sections matching
/// `sections`, and at least one checked step. Everything the UI cannot
/// produce is refused here, the backend being the source of truth.
fn validate_play_pattern(steps: &[bool], sections: u8, numerator: usize) -> Result<(), AppError> {
    let n = numerator.clamp(1, PlayPattern::MAX_STEPS);
    let valid = !steps.is_empty()
        && steps.len() <= PlayPattern::MAX_STEPS
        && sections > 0
        && steps.len().is_multiple_of(n)
        && steps.len() == sections as usize * n
        && steps.iter().any(|&step| step);
    if valid {
        Ok(())
    } else {
        Err(err("play_pattern_invalid"))
    }
}

/// Stores a validated play pattern on a synth (see
/// [`validate_play_pattern`]). The pattern index restarts when the option is
/// turned on or the length changes; editing a step keeps the current
/// position.
fn store_play_pattern(
    synth: &mut Synth,
    enabled: bool,
    steps: Vec<bool>,
    sections: u8,
    numerator: usize,
) -> Result<PlayPattern, AppError> {
    validate_play_pattern(&steps, sections, numerator)?;
    let previous = &synth.config.play_pattern;
    let reset = (!previous.enabled && enabled) || previous.steps.len() != steps.len();
    let pattern = PlayPattern {
        enabled,
        steps,
        sections,
    };
    synth.config.play_pattern = pattern.clone();
    if reset {
        synth.playback.pattern_step = 0;
    } else if !pattern.steps.is_empty() {
        synth.playback.pattern_step %= pattern.steps.len();
    }
    Ok(pattern)
}

/// Stores the synth's play pattern: the steps of its own tempo on which a
/// pixel is played, the others being rests that leave the playhead on the
/// same pixel. Refuses a pattern without any checked step or longer than 16
/// steps. Returns the stored pattern so the UI reflects the source of truth.
#[tauri::command]
pub fn set_synth_play_pattern(
    id: u32,
    enabled: bool,
    steps: Vec<bool>,
    sections: u8,
    state: State<SynthState>,
    config_state: State<ConfigState>,
) -> Result<PlayPattern, AppError> {
    // Configuration first, then synths (see locks.rs).
    let numerator = config_state.config.lock_safe().time_signature.numerator();
    let mut synths = state.synths.lock_safe();
    let synth = synths.get_mut(&id).ok_or_else(|| synth_not_found(id))?;
    store_play_pattern(synth, enabled, steps, sections, numerator)
}

/// Appends a section to the synth's play pattern: a copy of the previous
/// section, checked steps included. Refused (as an invalid pattern) when the
/// total length would exceed 16 steps. Returns the stored pattern.
#[tauri::command]
pub fn add_synth_play_pattern_section(
    id: u32,
    state: State<SynthState>,
    config_state: State<ConfigState>,
) -> Result<PlayPattern, AppError> {
    let numerator = config_state.config.lock_safe().time_signature.numerator();
    let mut synths = state.synths.lock_safe();
    let synth = synths.get_mut(&id).ok_or_else(|| synth_not_found(id))?;
    let pattern = synth
        .config
        .play_pattern
        .with_added_section(numerator)
        .ok_or_else(|| err("play_pattern_invalid"))?;
    synth.config.play_pattern = pattern.clone();
    synth.playback.pattern_step %= pattern.steps.len();
    Ok(pattern)
}

/// Removes the last section of the synth's play pattern, filled or not.
/// Refused when it is the only one. When the removal leaves no checked step
/// (they all lived in the removed section), the first step is checked — the
/// "at least one checked step" invariant always holds. Returns the stored
/// pattern.
#[tauri::command]
pub fn remove_synth_play_pattern_section(
    id: u32,
    state: State<SynthState>,
    config_state: State<ConfigState>,
) -> Result<PlayPattern, AppError> {
    let numerator = config_state.config.lock_safe().time_signature.numerator();
    let mut synths = state.synths.lock_safe();
    let synth = synths.get_mut(&id).ok_or_else(|| synth_not_found(id))?;
    let pattern = synth
        .config
        .play_pattern
        .with_removed_section(numerator)
        .ok_or_else(|| err("play_pattern_invalid"))?;
    synth.config.play_pattern = pattern.clone();
    synth.playback.pattern_step %= pattern.steps.len();
    Ok(pattern)
}

/// Remaps every synth's play pattern when the time signature's numerator
/// changes (see [`PlayPattern::remapped`]): section by section, grown
/// sections get empty steps, shrunk ones lose their last steps, and whole
/// sections are dropped from the end when the result would exceed 16 steps.
/// Pure over the synth map, so the remap is unit-tested without Tauri.
/// Returns the changed patterns, sorted by id, so the caller can push them
/// to the UI.
pub fn remap_play_patterns(
    synths: &mut HashMap<u32, Synth>,
    old_numerator: usize,
    new_numerator: usize,
) -> Vec<(u32, PlayPattern)> {
    let mut changed = Vec::new();
    if old_numerator == new_numerator {
        return changed;
    }
    for synth in synths.values_mut() {
        let pattern = synth
            .config
            .play_pattern
            .remapped(old_numerator, new_numerator);
        if pattern != synth.config.play_pattern {
            synth.config.play_pattern = pattern.clone();
            synth.playback.pattern_step = 0;
            changed.push((synth.id, pattern));
        }
    }
    changed.sort_by_key(|(id, _)| *id);
    changed
}

/// Computes the mute cells resulting from stamping the synth's silence
/// pattern at the pixel (col, row), and returns the complete list of
/// muted cells as (col, row) pairs. Read-only: the frontend rebuilds its
/// mute zones from the result and pushes them through
/// `set_synth_mute_zones`, so the zone encoding and the undo history stay
/// owned by the UI.
///
/// The pattern is confined to the zone containing the clicked pixel and
/// follows the synth's reading direction within it (so the rhythm lines
/// up with the pixels the synth plays): a silence step mutes the pixel, a
/// play step unmutes it. With `silence_pattern_repeat` the pattern tiles
/// across the whole zone, wrapping around the clicked pixel; otherwise it
/// is applied once and stops at the end of the zone. A click outside the
/// selection leaves the silences untouched.
#[tauri::command]
pub fn compute_synth_silence_pattern(
    id: u32,
    col: u32,
    row: u32,
    state: State<SynthState>,
    image_state: State<ImageState>,
) -> Result<Vec<[u32; 2]>, AppError> {
    // Image then synths, in the mandated order (see locks.rs).
    crate::locks::with_locked_synth(&image_state, &state, id, |synth, image| {
        let Some(image) = image else {
            return Vec::new();
        };
        let width = image.width() as usize;
        let height = image.height() as usize;
        if width == 0 || height == 0 || col as usize >= width || row as usize >= height {
            return muted_cells(&synth.mute_zones);
        }
        let base: HashSet<usize> = synth
            .mute_zones
            .iter()
            .flat_map(|z| z.runs.iter())
            .flat_map(|r| {
                ((r.x0 as usize)..=(r.x1 as usize)).map(move |x| r.y as usize * width + x)
            })
            .collect();
        let muted = silence_pattern_cells(
            &synth.zones,
            width,
            height,
            synth.config.reading_direction,
            synth.config.sorted_reading,
            col,
            row,
            &synth.config.silence_pattern,
            synth.config.silence_pattern_repeat,
            &base,
        );
        let mut cells: Vec<[u32; 2]> = muted
            .into_iter()
            .map(|p| [(p % width) as u32, (p / width) as u32])
            .collect();
        cells.sort_unstable();
        cells
    })
}

/// Toggles the sorted reading of the pixel sequence: when enabled, the
/// selected pixels are ordered by their absolute position in the image
/// (in the reading direction) instead of being read zone by zone. The
/// playhead stays on the pixel it is playing.
#[tauri::command]
pub fn set_synth_sorted_reading(
    id: u32,
    enabled: bool,
    state: State<SynthState>,
    image_state: State<ImageState>,
) -> Result<(), AppError> {
    // Image then synths, in the mandated order (see locks.rs).
    crate::locks::with_locked_synth(&image_state, &state, id, |synth, image| {
        // The sequence order changes: remap the playhead onto the same pixel
        // so the reading continues where it is
        let mut cursor = 0;
        if let Some(img) = image {
            cursor = remapped_cursor(
                synth,
                &synth.zones,
                &synth.zones,
                synth.config.sorted_reading,
                enabled,
                synth.config.reading_direction,
                synth.config.reading_direction,
                img.width() as usize,
                img.height() as usize,
            );
        }

        synth.config.sorted_reading = enabled;
        synth.invalidate_sequence();
        synth.playback.cursor = cursor;
        synth.playback.end_pending = false;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Synth;

    fn state_with_ids(ids: &[u32]) -> HashMap<u32, Synth> {
        ids.iter().map(|&id| (id, Synth::new(id))).collect()
    }

    #[test]
    fn first_free_channel_of_an_empty_stack_is_one() {
        assert_eq!(first_free_channel(&HashMap::new()), 0);
    }

    #[test]
    fn first_free_channel_takes_the_lowest_unused() {
        let mut synths = state_with_ids(&[1, 2, 3]);
        synths.get_mut(&1).unwrap().config.channel = 0;
        synths.get_mut(&2).unwrap().config.channel = 2;
        synths.get_mut(&3).unwrap().config.channel = 1;
        // 0, 1, 2 taken → 3
        assert_eq!(first_free_channel(&synths), 3);
        // A gap below (1 freed) → 1
        synths.get_mut(&3).unwrap().config.channel = 5;
        assert_eq!(first_free_channel(&synths), 1);
    }

    #[test]
    fn first_free_channel_restarts_at_one_when_full() {
        let ids: Vec<u32> = (1..=16).collect();
        let mut synths = state_with_ids(&ids);
        for (i, synth) in synths.values_mut().enumerate() {
            synth.config.channel = i as u8;
        }
        // Every channel used → back to channel 1 (internal 0)
        assert_eq!(first_free_channel(&synths), 0);
    }

    #[test]
    fn renumber_assigns_ids_in_display_order() {
        // Synths #1 and #2 deleted from a stack of 4: the remaining ids
        // are renumbered 1..N following the display order
        let mut synths = state_with_ids(&[1, 3, 4]);
        for (&id, synth) in synths.iter_mut() {
            synth.config.channel = id as u8; // mark each synth to track the moves
        }
        let mut next_id = 5;

        renumber_synths(&mut synths, &mut next_id, &[3, 1, 4]).unwrap();

        assert_eq!(synths.len(), 3);
        let mut ids: Vec<u32> = synths.keys().copied().collect();
        ids.sort(); // HashMap iteration order is arbitrary
        assert_eq!(ids, vec![1, 2, 3]);
        // The synths themselves moved with their state
        assert_eq!(synths.get(&1).unwrap().config.channel, 3);
        assert_eq!(synths.get(&2).unwrap().config.channel, 1);
        assert_eq!(synths.get(&3).unwrap().config.channel, 4);
        // The id field follows the renumbering
        assert_eq!(synths.get(&2).unwrap().id, 2);
        // The next created synth continues right after the stack
        assert_eq!(next_id, 4);
    }

    #[test]
    fn renumber_already_ordered_stack_is_a_no_op() {
        let mut synths = state_with_ids(&[1, 2]);
        let mut next_id = 3;
        renumber_synths(&mut synths, &mut next_id, &[1, 2]).unwrap();
        assert_eq!(synths.get(&1).unwrap().id, 1);
        assert_eq!(synths.get(&2).unwrap().id, 2);
        assert_eq!(next_id, 3);
    }

    #[test]
    fn renumber_rejects_incomplete_order() {
        let mut synths = state_with_ids(&[1, 2, 3]);
        let mut next_id = 4;
        assert!(renumber_synths(&mut synths, &mut next_id, &[1, 2]).is_err());
        // Nothing was mutated
        assert_eq!(synths.len(), 3);
        assert_eq!(next_id, 4);
    }

    fn playing_synth(id: u32) -> Synth {
        let mut synth = Synth::new(id);
        synth.playback.playing = true;
        synth
    }

    fn armed_synth(id: u32) -> Synth {
        let mut synth = Synth::new(id);
        synth.playback.start_pending = true;
        synth.playback.armed = true;
        synth
    }

    #[test]
    fn scene_launch_plan_arms_selected_and_quantizes_unselected_stops() {
        let mut synths = state_with_ids(&[1, 2, 3, 4]);
        synths.insert(2, playing_synth(2)); // selected and already playing
        synths.insert(3, playing_synth(3)); // unselected, playing
        synths.insert(4, armed_synth(4)); // unselected, not playing yet

        let plan = scene_launch_plan(&synths, &[1, 2], LaunchQuantize::Beat);
        assert_eq!(plan.started, vec![1]);
        assert_eq!(plan.stopped, vec![4]);
        assert_eq!(plan.stop_pending, vec![3]);

        // Beat/Bar defer the playing synth's stop; the armed one is
        // cancelled immediately because it has no beat in progress.
        let plan = scene_launch_plan(&synths, &[1, 2], LaunchQuantize::Bar);
        assert_eq!(plan.stopped, vec![4]);
        assert_eq!(plan.stop_pending, vec![3]);
    }

    #[test]
    fn scene_launch_plan_off_stops_unselected_immediately() {
        let mut synths = state_with_ids(&[1, 2, 3]);
        synths.insert(2, playing_synth(2));
        synths.insert(3, playing_synth(3));

        let plan = scene_launch_plan(&synths, &[1], LaunchQuantize::Off);
        assert_eq!(plan.started, vec![1]);
        assert_eq!(plan.stopped, vec![2, 3]);
        assert!(plan.stop_pending.is_empty());
    }

    #[test]
    fn scene_launch_plan_empty_scene_starts_nobody() {
        let mut synths = state_with_ids(&[1, 2]);
        synths.insert(1, playing_synth(1));
        synths.insert(2, playing_synth(2));

        let plan = scene_launch_plan(&synths, &[], LaunchQuantize::Beat);
        assert!(plan.started.is_empty());
        assert!(plan.stopped.is_empty());
        assert_eq!(plan.stop_pending, vec![1, 2]);
    }

    #[test]
    fn scene_stop_plan_quantizes_playing_synths_and_cancels_armed_ones() {
        let mut synths = state_with_ids(&[1, 2, 3, 4]);
        synths.insert(1, playing_synth(1)); // scene member
        synths.insert(2, armed_synth(2)); // scene member
        synths.insert(3, playing_synth(3)); // outside the scene
                                            // 4 is a stopped scene member

        let plan = scene_stop_plan(&synths, &[1, 2, 4], LaunchQuantize::Beat);
        assert_eq!(plan.stop_pending, vec![1]);
        assert_eq!(plan.stopped, vec![2]);

        // Off stops the playing member immediately too.
        let plan = scene_stop_plan(&synths, &[1, 2, 4], LaunchQuantize::Off);
        assert_eq!(plan.stopped, vec![1, 2]);
        assert!(plan.stop_pending.is_empty());
    }

    #[test]
    fn arm_synth_playback_uses_the_mode_and_cancels_a_pending_stop() {
        let mut synth = Synth::new(1);
        synth.playback.stop_pending = true;
        synth.playback.pattern_step = 5;

        assert_eq!(
            arm_synth_playback(&mut synth, LaunchQuantize::Beat),
            SynthPlaybackState::Armed
        );
        assert!(synth.playback.start_pending);
        assert!(synth.playback.armed);
        assert!(!synth.playback.playing);
        assert!(!synth.playback.stop_pending);
        assert_eq!(synth.playback.pattern_step, 0);

        synth.playback.playing = true;
        synth.playback.armed = false;
        assert_eq!(
            arm_synth_playback(&mut synth, LaunchQuantize::Off),
            SynthPlaybackState::Playing
        );
        assert!(synth.playback.start_pending);
        assert!(synth.playback.playing);
        assert!(!synth.playback.armed);
        assert!(!synth.playback.end_pending);
        assert!(!synth.playback.stop_pending);
    }

    #[test]
    fn renumber_rejects_unknown_id() {
        let mut synths = state_with_ids(&[1, 3]);
        let mut next_id = 4;
        assert!(renumber_synths(&mut synths, &mut next_id, &[1, 2]).is_err());
        assert_eq!(synths.len(), 2);
        assert_eq!(next_id, 4);
    }

    #[test]
    fn renumber_preserves_display_numbers() {
        // The display number is the synth's stable identity for the
        // default title: reordering the stack renumbers the ids but must
        // never touch it
        let mut synths = state_with_ids(&[1, 3]);
        synths.get_mut(&1).unwrap().display_number = 1;
        synths.get_mut(&3).unwrap().display_number = 3;
        let mut next_id = 4;

        renumber_synths(&mut synths, &mut next_id, &[3, 1]).unwrap();

        // Ids follow the new display order...
        assert_eq!(synths.get(&1).unwrap().id, 1);
        assert_eq!(synths.get(&2).unwrap().id, 2);
        // ...but each synth kept its original display number
        assert_eq!(synths.get(&1).unwrap().display_number, 3);
        assert_eq!(synths.get(&2).unwrap().display_number, 1);
    }

    #[test]
    fn renumber_rejects_duplicate_ids() {
        let mut synths = state_with_ids(&[1, 2]);
        let mut next_id = 3;
        assert!(renumber_synths(&mut synths, &mut next_id, &[2, 2]).is_err());
        assert_eq!(synths.len(), 2);
        assert_eq!(next_id, 3);
    }

    #[test]
    fn copy_config_between_replaces_params_but_keeps_routing() {
        let mut synths = state_with_ids(&[1, 2]);
        {
            let src = synths.get_mut(&1).unwrap();
            src.config.tempo_ratio = 0.5;
            src.config.mode = SynthMode::Polyphonic;
            src.config.volume = 64;
            src.config.hue_shift = 200;
            src.config.note_mapping = NoteMapping::SectorsDescending;
            src.config.midi_port = 3;
            src.config.channel = 5;
        }
        {
            let dst = synths.get_mut(&2).unwrap();
            dst.config.midi_port = 9;
            dst.config.channel = 2;
            dst.playback.cached_sequence = Some(crate::state::CachedSequence {
                width: 1,
                height: 1,
                sequence: vec![],
            });
        }

        copy_config_between(&mut synths, 1, 2).unwrap();

        let dst = synths.get(&2).unwrap();
        assert_eq!(dst.config.tempo_ratio, 0.5);
        assert!(matches!(dst.config.mode, SynthMode::Polyphonic));
        assert_eq!(dst.config.volume, 64);
        assert_eq!(dst.config.hue_shift, 200);
        assert_eq!(dst.config.note_mapping, NoteMapping::SectorsDescending);
        // Routing preserved on the target
        assert_eq!(dst.config.midi_port, 9);
        assert_eq!(dst.config.channel, 2);
        // The derived pixel sequence is dropped
        assert!(dst.playback.cached_sequence.is_none());
    }

    #[test]
    fn copy_config_between_self_is_a_no_op() {
        let mut synths = state_with_ids(&[1]);
        synths.get_mut(&1).unwrap().config.tempo_ratio = 0.75;
        copy_config_between(&mut synths, 1, 1).unwrap();
        assert_eq!(synths.get(&1).unwrap().config.tempo_ratio, 0.75);
    }

    #[test]
    fn copy_config_between_reports_missing_ids() {
        let mut synths = state_with_ids(&[1, 2]);
        assert!(copy_config_between(&mut synths, 9, 2).is_err());
        assert!(copy_config_between(&mut synths, 1, 9).is_err());
        // Nothing was mutated
        assert_eq!(synths.len(), 2);
    }

    fn pattern(bits: &[usize]) -> [bool; 16] {
        let mut steps = [false; 16];
        for &i in bits {
            steps[i] = true;
        }
        steps
    }

    #[test]
    fn apply_pattern_once_mutes_only_the_covered_steps() {
        // A 20-pixel sequence, pattern with silences on steps 0 and 1,
        // stamped at index 2: only pixels 2 and 3 become silent
        let sequence: Vec<usize> = (0..20).collect();
        let muted = apply_silence_pattern(&sequence, 2, &pattern(&[0, 1]), false, &HashSet::new());
        assert_eq!(muted, HashSet::from([2, 3]));
    }

    #[test]
    fn apply_pattern_once_stops_at_the_end_of_the_sequence() {
        // Start near the end: the single pass stops at the end, it never
        // wraps back to the beginning
        let sequence: Vec<usize> = (0..4).collect();
        let muted = apply_silence_pattern(&sequence, 3, &pattern(&[0, 1]), false, &HashSet::new());
        // Only step 0 fits: it maps to index 3; step 1 is out of bounds
        assert_eq!(muted, HashSet::from([3]));
    }

    #[test]
    fn apply_pattern_repeat_tiles_the_whole_sequence() {
        // A 2-step silence on step 0, tiled over 5 pixels from index 0:
        // the pattern repeats every 16 steps, so only index 0 is silent
        let sequence: Vec<usize> = (0..5).collect();
        let muted = apply_silence_pattern(&sequence, 0, &pattern(&[0]), true, &HashSet::new());
        assert_eq!(muted, HashSet::from([0]));
    }

    #[test]
    fn apply_pattern_repeat_with_short_period_tiles_across_the_zone() {
        // Pattern "silence on even steps" (0, 2, 4, ...) tiled over 5
        // pixels: indices 0, 2, 4 are silent
        let sequence: Vec<usize> = (0..5).collect();
        let even = pattern(&[0, 2, 4, 6, 8, 10, 12, 14]);
        let muted = apply_silence_pattern(&sequence, 0, &even, true, &HashSet::new());
        assert_eq!(muted, HashSet::from([0, 2, 4]));
    }

    #[test]
    fn apply_pattern_play_steps_unmute_existing_silences() {
        // Pixel 2 is already muted; a play step over it clears the mute
        let sequence: Vec<usize> = (0..4).collect();
        let base = HashSet::from([2]);
        let muted = apply_silence_pattern(&sequence, 0, &pattern(&[]), false, &base);
        assert!(muted.is_empty());
    }

    #[test]
    fn apply_pattern_on_empty_sequence_is_a_no_op() {
        let base = HashSet::from([7]);
        let muted = apply_silence_pattern(&[], 0, &pattern(&[0]), true, &base);
        assert_eq!(muted, base);
    }

    #[test]
    fn muted_cells_returns_sorted_pairs() {
        let zone = Zone::from_cells(0, &[(2, 1), (0, 0), (1, 0), (5, 2)]);
        let cells = muted_cells(&[zone]);
        assert_eq!(cells, vec![[0, 0], [1, 0], [2, 1], [5, 2]]);
    }

    // Two disjoint 1x4 zones on an 8x1 grid: A = cols 0..3, B = cols 4..7
    fn two_zones() -> Vec<Zone> {
        vec![
            Zone::from_cells(0, &[(0, 0), (1, 0), (2, 0), (3, 0)]),
            Zone::from_cells(1, &[(4, 0), (5, 0), (6, 0), (7, 0)]),
        ]
    }

    #[test]
    fn silence_pattern_stays_inside_the_clicked_zone() {
        // Silence on step 0, no repeat, clicked on the first pixel of zone
        // A: only pixel 0 is muted, zone B (pixels 4..7) is untouched
        let zones = two_zones();
        let muted = silence_pattern_cells(
            &zones,
            8,
            1,
            ReadingDirection::LeftToRight,
            false,
            0,
            0,
            &pattern(&[0]),
            false,
            &HashSet::new(),
        );
        assert_eq!(muted, HashSet::from([0]));
    }

    #[test]
    fn silence_pattern_clicked_in_the_second_zone_leaves_the_first_alone() {
        let zones = two_zones();
        let muted = silence_pattern_cells(
            &zones,
            8,
            1,
            ReadingDirection::LeftToRight,
            false,
            4,
            0,
            &pattern(&[0]),
            false,
            &HashSet::new(),
        );
        assert_eq!(muted, HashSet::from([4]));
    }

    #[test]
    fn silence_pattern_without_repeat_stops_at_the_zone_end() {
        // Clicked on pixel 2 of zone A: only the steps that fit before the
        // end of the zone (pixels 2 and 3) are applied; the sweep does not
        // wrap back to pixel 0
        let zones = two_zones();
        let muted = silence_pattern_cells(
            &zones,
            8,
            1,
            ReadingDirection::LeftToRight,
            false,
            2,
            0,
            &pattern(&[0]),
            false,
            &HashSet::new(),
        );
        assert_eq!(muted, HashSet::from([2]));
    }

    #[test]
    fn silence_pattern_with_repeat_tiles_only_within_the_clicked_zone() {
        // Silence on steps 0 and 1, repeat: within zone A both pixels 0 and
        // 1 are muted (wrapping inside the zone), zone B is untouched
        let zones = two_zones();
        let muted = silence_pattern_cells(
            &zones,
            8,
            1,
            ReadingDirection::LeftToRight,
            false,
            0,
            0,
            &pattern(&[0, 1]),
            true,
            &HashSet::new(),
        );
        assert_eq!(muted, HashSet::from([0, 1]));
    }

    #[test]
    fn silence_pattern_outside_every_zone_is_a_no_op() {
        let zones = two_zones();
        let base = HashSet::from([2]);
        // (7, 1) is outside the grid (height 1): no zone contains it
        let muted = silence_pattern_cells(
            &zones,
            8,
            1,
            ReadingDirection::LeftToRight,
            false,
            7,
            1,
            &pattern(&[0]),
            true,
            &base,
        );
        assert_eq!(muted, base);
    }

    #[test]
    fn from_synth_preserves_the_silence_pattern() {
        // Saving the current settings as the default template clones the
        // whole config (see set_default_synth_from), so the pattern must
        // survive the trip
        let mut synth = Synth::new(1);
        synth.config.silence_pattern = pattern(&[3, 7]);
        synth.config.silence_pattern_repeat = true;
        let template = crate::state::SynthConfig::from_synth(&synth);
        assert_eq!(template.silence_pattern, pattern(&[3, 7]));
        assert!(template.silence_pattern_repeat);
        // Sanitizing (config file / session restore) keeps it too
        let sanitized = template.sanitized();
        assert_eq!(sanitized.silence_pattern, pattern(&[3, 7]));
        assert!(sanitized.silence_pattern_repeat);
    }

    #[test]
    fn from_synth_preserves_the_accent() {
        // Saving the current settings as the default template clones the
        // whole config, so the accent must survive the trip too.
        let mut synth = Synth::new(1);
        synth.config.accent_enabled = true;
        synth.config.accent_pattern[2] = AccentLevel::Strong;
        let template = crate::state::SynthConfig::from_synth(&synth);
        assert!(template.accent_enabled);
        assert_eq!(template.accent_pattern[2], AccentLevel::Strong);
        // Sanitizing (config file / session restore) keeps it too
        let sanitized = template.sanitized();
        assert!(sanitized.accent_enabled);
        assert_eq!(sanitized.accent_pattern[2], AccentLevel::Strong);
    }

    #[test]
    fn default_silence_pattern_plays_the_four_downbeats() {
        // Steps 1, 5, 9 and 13 (indices 0, 4, 8, 12) play; the rest are
        // silences
        let steps = crate::state::default_silence_pattern();
        for (i, &silent) in steps.iter().enumerate() {
            assert_eq!(silent, i % 4 != 0, "step {i}");
        }
    }

    fn play_pattern(steps: &[bool], sections: u8) -> PlayPattern {
        PlayPattern {
            enabled: true,
            steps: steps.to_vec(),
            sections,
        }
    }

    #[test]
    fn store_play_pattern_refuses_an_invalid_update() {
        let mut synth = Synth::new(1);

        // No checked step
        assert!(store_play_pattern(&mut synth, true, vec![false; 4], 1, 4).is_err());
        // Longer than 16 steps
        assert!(store_play_pattern(&mut synth, true, vec![true; 17], 1, 4).is_err());
        // Not a whole number of N-step sections
        assert!(store_play_pattern(&mut synth, true, vec![true, false, false], 1, 4).is_err());
        // Zero sections
        assert!(store_play_pattern(&mut synth, true, vec![true; 4], 0, 4).is_err());
        // The section count must match the length
        assert!(store_play_pattern(&mut synth, true, vec![true; 8], 1, 4).is_err());

        // Nothing was stored by the refused updates
        assert!(!synth.config.play_pattern.enabled);
        assert_eq!(synth.config.play_pattern, PlayPattern::default());
    }

    #[test]
    fn store_play_pattern_accepts_and_restarts_the_index() {
        let mut synth = Synth::new(1);
        synth.playback.pattern_step = 3;

        let stored =
            store_play_pattern(&mut synth, true, vec![true, false, false, false], 1, 4).unwrap();
        assert!(stored.enabled);
        assert_eq!(stored.steps, vec![true, false, false, false]);
        // Enabling from off restarts the pattern
        assert_eq!(synth.playback.pattern_step, 0);

        // Editing a step (same length) keeps the position
        synth.playback.pattern_step = 2;
        store_play_pattern(&mut synth, true, vec![true, true, false, false], 1, 4).unwrap();
        assert_eq!(synth.playback.pattern_step, 2);

        // A length change restarts the pattern (the position may point
        // past the new length)
        store_play_pattern(&mut synth, true, vec![true; 8], 2, 4).unwrap();
        assert_eq!(synth.playback.pattern_step, 0);
    }

    #[test]
    fn remap_play_patterns_updates_every_synth_and_reports_changes() {
        let mut synths = state_with_ids(&[1, 2, 3]);
        synths.get_mut(&1).unwrap().config.play_pattern =
            play_pattern(&[true, false, false, false], 1);
        synths.get_mut(&2).unwrap().config.play_pattern =
            play_pattern(&[true, false, false, false, false, false, false, false], 2);
        synths.get_mut(&2).unwrap().playback.pattern_step = 5;
        // #3 keeps the disabled default: it is normalized too
        let before = synths.get(&3).unwrap().config.play_pattern.clone();

        let changed = remap_play_patterns(&mut synths, 4, 5);

        // #1 and #2 changed (grown to 5-step sections); #3's 1-step default
        // is normalized to a 5-step section and therefore changes as well
        assert!(changed.iter().any(|(id, _)| *id == 1));
        assert!(changed.iter().any(|(id, _)| *id == 2));
        assert!(changed.iter().any(|(id, _)| *id == 3));
        assert_eq!(synths.get(&1).unwrap().config.play_pattern.steps.len(), 5);
        assert_eq!(synths.get(&2).unwrap().config.play_pattern.steps.len(), 10);
        assert_eq!(synths.get(&2).unwrap().playback.pattern_step, 0);
        assert_ne!(
            synths.get(&3).unwrap().config.play_pattern,
            before,
            "the default pattern is normalized to the new N"
        );

        // Same numerator: nothing to do
        assert!(remap_play_patterns(&mut synths, 5, 5).is_empty());
    }

    #[test]
    fn rewind_synth_resets_the_pattern_index() {
        let mut synth = Synth::new(1);
        synth.playback.cursor = 7;
        synth.playback.end_pending = true;
        synth.playback.tempo_accumulator = 0.5;
        synth.playback.pattern_step = 3;

        rewind_synth(&mut synth);

        assert_eq!(synth.playback.cursor, 0);
        assert!(!synth.playback.end_pending);
        assert_eq!(synth.playback.tempo_accumulator, 0.0);
        assert_eq!(synth.playback.pattern_step, 0);
    }
}
