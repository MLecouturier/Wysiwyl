//! Crash recovery: rebuild the frontend UI from the live engine state.
//!
//! Tauri reloads the webview when the Web Content process dies (memory
//! pressure, watchdog kill). The Rust engine — image, synths, transport —
//! keeps running untouched: only the page is gone, and a fresh page has no
//! image and no synth card. The frontend owns half of a session (image
//! sliders, colors, LFOs, scenes, projection effect, current session file),
//! so it reports that half here on every edit (`report_session_ui`); after a
//! reload it asks for the whole thing back (`get_live_session`) and applies
//! it with the normal session-restore path.
//!
//! The snapshot lives in memory only: a fresh application process has none,
//! so a normal launch never restores anything, and the payload is built from
//! the live state (zones, names, playback included) rather than from a stale
//! file.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::error::{err, AppError};
use crate::locks::MutexExt;
use crate::metronome::MetronomeState;
use crate::session::{
    sanitize_scenes, snapshot_live, SceneEntry, SessionImageSettings, SessionSynth, SessionUi,
    SESSION_VERSION,
};
use crate::state::{ImageState, LaunchQuantize, SynthPlaybackState, SynthState};

/// Frontend-owned state of the current document, kept in memory by
/// `report_session_ui` (see the module documentation).
#[derive(Default)]
pub struct RecoveryState {
    snapshot: Mutex<Option<RecoverySnapshot>>,
}

#[derive(Clone)]
struct RecoverySnapshot {
    ui: SessionUi,
    /// Session file the document is bound to (`None`: never saved).
    path: Option<String>,
    /// Title of a document without a session file (the image's name).
    document_name: Option<String>,
    /// Unsaved-changes flag, so the restored window keeps offering a save.
    dirty: bool,
    /// The projection window was open: the reloaded page closes the orphan
    /// it inherited instead of adopting it.
    mirror_open: bool,
}

/// Transport state of one synth as the engine holds it right now: a reload
/// does not stop playback, so the restored card must reflect it.
#[derive(Serialize, Debug)]
pub struct LiveSynthState {
    pub id: u32,
    pub state: SynthPlaybackState,
}

/// A session rebuilt from the live engine state: the shape of a loaded
/// session, plus what the frontend needs to resume the document it had.
#[derive(Serialize, Debug)]
pub struct LiveSession {
    pub version: u32,
    pub path: Option<String>,
    pub document_name: Option<String>,
    pub dirty: bool,
    pub mirror_open: bool,
    pub bpm: u32,
    pub launch_quantize: LaunchQuantize,
    pub image_base64: String,
    pub orig_width: u32,
    pub orig_height: u32,
    pub image_settings: SessionImageSettings,
    pub synths: Vec<SessionSynth>,
    pub scenes: Vec<SceneEntry>,
    pub playback: Vec<LiveSynthState>,
}

/// Stores the frontend-owned half of the session state. Called (throttled)
/// by the page on every edit; `ui == None` clears the snapshot (nothing to
/// restore). Deliberately cheap: the payload is kept as received, the whole
/// session is only assembled on demand by `get_live_session`.
#[tauri::command]
pub fn report_session_ui(
    state: State<RecoveryState>,
    ui: Option<SessionUi>,
    path: Option<String>,
    document_name: Option<String>,
    dirty: bool,
    mirror_open: bool,
) {
    let mut snapshot = state.snapshot.lock_safe();
    *snapshot = ui.map(|ui| RecoverySnapshot {
        ui,
        path,
        document_name,
        dirty,
        mirror_open,
    });
}

/// Rebuilds a session from the live engine state, for a page that just
/// reloaded (see the module documentation). `None` when nothing is worth
/// restoring: no UI snapshot (a fresh launch, or the page died before its
/// first report) or no image on the backend (a fresh document).
#[tauri::command]
pub async fn get_live_session(app: AppHandle) -> Result<Option<LiveSession>, AppError> {
    let snapshot = {
        let state = app.state::<RecoveryState>();
        let guard = state.snapshot.lock_safe();
        guard.clone()
    };
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    tauri::async_runtime::spawn_blocking(move || build_live_session(&app, snapshot))
        .await
        .map_err(|e| err("processing_failed").with_param("details", e))?
}

fn build_live_session(
    app: &AppHandle,
    snapshot: RecoverySnapshot,
) -> Result<Option<LiveSession>, AppError> {
    // A document without an image has nothing to restore (and nothing a
    // session could hold): the page starts empty, exactly like a launch.
    if app.state::<ImageState>().original.lock_safe().is_none() {
        return Ok(None);
    }

    let live = snapshot_live(app, &snapshot.ui)?;
    let valid_synth_ids: HashSet<u32> = live.synths.iter().map(|synth| synth.id).collect();
    let scenes = sanitize_scenes(&snapshot.ui.scenes, &valid_synth_ids);

    // The transport state reads under the synth lock only; the engine keeps
    // playing throughout.
    let playback: Vec<LiveSynthState> = {
        let synth_state = app.state::<SynthState>();
        let synths = synth_state.synths.lock_safe();
        live.synths
            .iter()
            .map(|entry| LiveSynthState {
                id: entry.id,
                state: synths
                    .get(&entry.id)
                    .map(|synth| synth.playback_state())
                    .unwrap_or(SynthPlaybackState::Stopped),
            })
            .collect()
    };

    let metronome = app.state::<MetronomeState>();

    Ok(Some(LiveSession {
        version: SESSION_VERSION,
        path: snapshot.path,
        document_name: snapshot.document_name,
        dirty: snapshot.dirty,
        mirror_open: snapshot.mirror_open,
        // The engine owns the tempo and the launch quantization: read them
        // live rather than trusting the (possibly older) UI snapshot.
        bpm: metronome.bpm.load(Ordering::Relaxed).clamp(20, 300),
        launch_quantize: metronome.launch_quantize(),
        image_base64: live.image.data,
        orig_width: live.orig_width,
        orig_height: live.orig_height,
        image_settings: snapshot.ui.image_settings(),
        synths: live.synths,
        scenes,
        playback,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot round-trips: the fields the page sent come back unchanged
    /// (the session assembly itself is covered by the `session` tests).
    #[test]
    fn snapshot_keeps_what_the_frontend_reported() {
        let json = r##"{
            "bpm": 128,
            "grid_slider": 500,
            "contrast": 12.5,
            "brightness": -20,
            "vibrance": 3.0,
            "posterize_levels": null,
            "texture": 0.0,
            "clarity": 0.0,
            "simplify": 0.0,
            "wand_tolerance": 48,
            "synth_colors": [{ "id": 3, "color": "#11aa22" }],
            "scenes": []
        }"##;
        let ui: SessionUi = serde_json::from_str(json).unwrap();
        let snapshot = RecoverySnapshot {
            ui,
            path: Some("/tmp/session.wysiwyl".into()),
            document_name: None,
            dirty: true,
            mirror_open: false,
        };
        assert_eq!(snapshot.path.as_deref(), Some("/tmp/session.wysiwyl"));
        assert!(snapshot.dirty);
        assert!(!snapshot.mirror_open);
        assert_eq!(snapshot.ui.bpm, 128);
        assert_eq!(snapshot.ui.synth_colors[0].id, 3);
        assert_eq!(snapshot.ui.image_settings().wand_tolerance, 48);
        assert_eq!(snapshot.ui.image_settings().grid_slider, 500);
    }
}
