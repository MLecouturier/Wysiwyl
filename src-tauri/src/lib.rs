pub mod config;
pub mod error;
pub mod fsutil;
pub mod gate;
pub mod heartbeat;
pub mod highlight;
pub mod image_processing;
pub mod locks;
pub mod metronome;
pub mod midi;
pub mod open;
pub mod profiling;
pub mod recovery;
pub mod session;
pub mod state;
pub mod synth;
pub mod updater;
pub mod zone;

use config::ConfigState;
use locks::MutexExt;
use metronome::MetronomeState;
use state::{ImageState, MidiState, SynthState};
use tauri::Manager;

pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(ImageState::default())
        .manage(image_processing::RenderCacheState::default())
        .manage(MetronomeState::default())
        .manage(SynthState::default())
        .manage(MidiState::default())
        .manage(updater::PendingUpdate::default())
        .manage(open::PendingOpen::default())
        .manage(recovery::RecoveryState::default())
        .manage(heartbeat::HeartbeatState::default())
        .manage(ConfigState {
            config: std::sync::Mutex::new(config::AppConfig::default()),
            known_mtime: std::sync::atomic::AtomicU64::new(0),
            watcher_started: std::sync::atomic::AtomicBool::new(false),
        })
        .setup(|app| {
            // Profiling-only: a 5 s reporter of the wake / MIDI / event
            // counters (a no-op in every normal build).
            profiling::start_reporter();
            let midi_state = app.state::<MidiState>();
            midi::auto_connect(&midi_state);
            midi::start_midi_input_listeners(app.handle(), &midi_state);
            // The app's own virtual MIDI input port, for a DAW to send its
            // MIDI clock straight to Wysiwyl (Unix only)
            #[cfg(unix)]
            midi::start_virtual_input_listener(app.handle());
            // Hot-plug: stale output connections dropped, new inputs listened to
            midi::start_port_watcher(app.handle().clone());

            // Delayed Note Off scheduler (pizzicato minimum gate, manual step)
            app.manage(gate::GateState::start(app.handle().clone()));
            app.manage(session::SessionPaths::default());

            // Load the persisted configuration and apply it
            let loaded = config::load_config(app.handle());
            {
                let config_state = app.state::<ConfigState>();
                *config_state.config.lock_safe() = loaded.clone();
            }
            let metronome_state = app.state::<MetronomeState>();
            // default_bpm is sanitized on load (20-300)
            metronome_state
                .bpm
                .store(loaded.default_bpm, std::sync::atomic::Ordering::Relaxed);
            metronome_state.apply_clock_mode(loaded.clock_mode, loaded.clock_source.clone());

            Ok(())
        })
        // Command registry: the complete frontend/backend IPC surface,
        // grouped by domain. Each command is defined in its module; this
        // list is the single index of what the webview may call.
        .invoke_handler(tauri::generate_handler![
            // --- Configuration (config.rs) ---
            config::get_config,
            config::open_config_file,
            config::set_time_signature,
            config::set_default_synth_from,
            config::set_quickstart_dismissed_version,
            // --- Image (image_processing.rs) ---
            image_processing::rotate_image,
            image_processing::crop_image,
            image_processing::preview_image_transform,
            image_processing::apply_image_transform,
            image_processing::apply_image_adjustments,
            image_processing::mirror_grid,
            // --- Synth highlight (highlight.rs) ---
            highlight::get_synth_highlight_buffer,
            // --- Sessions (session.rs) ---
            session::save_session,
            // --- Open a file (open.rs) ---
            open::pick_open_file,
            open::open_picked_file,
            // --- MIDI ports / programs (midi.rs) ---
            midi::list_midi_ports,
            midi::get_known_programs,
            // --- Metronome / clock (metronome.rs) ---
            metronome::start_metronome,
            metronome::stop_metronome,
            metronome::set_metronome_bpm,
            metronome::set_launch_quantize,
            metronome::get_launch_quantize,
            metronome::is_metronome_running,
            metronome::now_epoch_ms,
            metronome::step_synth,
            // --- Synthesizers (synth.rs) ---
            synth::add_synth,
            synth::copy_synth_params,
            synth::remove_synth,
            synth::set_synth_order,
            synth::start_synth,
            synth::launch_scene,
            synth::stop_scene,
            synth::stop_synth,
            synth::panic_all,
            synth::clear_synths,
            synth::reset_synth_cursor,
            synth::synth_playback_state,
            synth::set_synth_channel,
            synth::set_synth_midi_port,
            synth::set_synth_program,
            synth::set_synth_name,
            synth::set_synth_tempo,
            synth::set_synth_quantize,
            synth::set_synth_chance,
            synth::set_synth_chance_probability,
            synth::set_synth_note_offset,
            synth::set_synth_velocity_range,
            synth::set_synth_velocity_relative,
            synth::set_synth_volume,
            synth::set_synth_loop,
            synth::set_synth_back_n_forth,
            synth::set_synth_reading_direction,
            synth::set_synth_sorted_reading,
            synth::set_synth_zones,
            synth::set_synth_mute_zones,
            synth::set_synth_accent,
            synth::set_synth_play_pattern,
            synth::add_synth_play_pattern_section,
            synth::remove_synth_play_pattern_section,
            synth::set_synth_mode,
            synth::set_synth_hue_shift,
            synth::set_synth_note_mapping,
            synth::set_synth_note_lengths,
            synth::set_synth_pattern_length,
            synth::set_synth_note_length_reversed,
            synth::set_synth_note_length_ternary,
            synth::set_synth_note_sustain,
            synth::set_synth_note_legato,
            synth::set_synth_note_ranges,
            synth::set_synth_scale,
            synth::set_synth_channel_enabled,
            // --- Auto-update (updater.rs) ---
            updater::check_update,
            updater::install_update,
            // --- Crash recovery (recovery.rs) ---
            recovery::report_session_ui,
            recovery::get_live_session,
            // --- Hidden-window LFO clock (heartbeat.rs) ---
            heartbeat::set_lfo_heartbeat,
        ]);

    // A webview reload (macOS / iOS) follows the death of its Web Content
    // process: WebKit kills it when the page's main thread stays blocked
    // (watchdog) or under memory pressure. The engine keeps running
    // untouched, only the page is gone. Tauri reloads it by default; this
    // explicit handler does the same and leaves a dated trace, and the
    // reloaded page reattaches to the live state through recovery.rs.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let builder = builder.on_web_content_process_terminate(|webview| {
        eprintln!("[wysiwyl] web content process terminated — reloading the webview");
        if let Err(e) = webview.reload() {
            eprintln!("[wysiwyl] failed to reload the webview: {e}");
        }
    });

    builder
        .build(tauri::generate_context!())
        .expect("Error while launching the Tauri application")
        .run(|app, event| {
            // Last-resort kill switch: on any exit path (window close, app
            // quit, process restart) silence every note before the MIDI
            // connections are torn down — a device that does not reset on
            // port close would otherwise keep the last Note Ons ringing.
            if let tauri::RunEvent::Exit = event {
                synth::panic_all_state(&app.state::<SynthState>(), &app.state::<MidiState>());
            }
        });
}
