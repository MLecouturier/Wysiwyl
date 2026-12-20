// Metronome: BPM controls and tick LED.

import { t } from '../core/i18n.js';
import { clampBpm } from '../core/utils.js';
import { attachVerticalDrag } from '../core/drag-value.js';
import { appEvents } from '../core/state.js';
import { createMetronomeLead } from './metronome-lead.js';

// Metronome domain: the BPM controls, the tick LED and the DAW-sync state.
// Owns the BPM input; the caller injects the cross-domain hooks it needs
// (the zone-label refresh on a tempo change, the play-state probe before
// stopping, and the cleanup run when the metronome goes idle). The clock
// mode itself (internal / auto / one input / master) is a config-file
// setting applied by the backend; the UI only reflects an incoming clock.

// Whole-number clamp to 20–300, shared with the session code
export { clampBpm };

// Current tempo as shown in the BPM input (the UI source of truth), for
// modules that need the tempo without holding the metronome instance.
export function currentBpm() {
    return Number(document.querySelector('#bpm-input')?.value) || 120;
}

// Whether a beat event is newer than the last one shown. The ordering key is
// the event's sequence number, not the beat index: the index is derived from
// the wake at the signature's current beat unit, so it moves backwards when
// the denominator shrinks (switching 8 → 4 doubles the unit and halves the
// index) and would freeze the display until it caught up. The sequence keeps
// growing across signature changes and DAW transport re-anchors. A missing
// sequence is applied (defensive: the tick stays authoritative).
export function isNewerBeat(lastSeq, seq) {
    return !Number.isFinite(seq) || seq > lastSeq;
}

export function createMetronome({ isPlaying, updateZonesLabels, onIdle }) {
    const { invoke } = window.__TAURI__.core;
    const { listen } = window.__TAURI__.event;

    const bpmInput = document.querySelector('#bpm-input');
    const metronomeLed = document.querySelector('#metronome-led');
    const beatRing = document.querySelector('.beat-ring');
    const denominatorSelect = document.querySelector('#time-signature-denominator');

    let running = false;
    let synced = false;
    // Last sequence applied to the display: the lead may show a beat ahead of
    // the authoritative tick, which then becomes a no-op (see applyBeat). The
    // sequence is monotonic, so a signature change or a DAW transport
    // re-anchor (which move the beat index/wake backwards) never freezes the
    // ring.
    let lastShownSeq = -1;

    const getBpm = () => clampBpm(bpmInput.value);

    // Pushes the tempo to the backend whether or not the metronome runs:
    // the manual step of a paused synth reads the backend's BPM too.
    function pushBpm(bpm) {
        return invoke('set_metronome_bpm', { bpm })
            .catch(err => console.error('Error in set_metronome_bpm:', err));
    }

    // Programmatic tempo change (config default, session restore)
    const setBpm = (value) => {
        const bpm = clampBpm(value);
        bpmInput.value = bpm;
        pushBpm(bpm);
    };

    async function applyBpm(newBpm) {
        const clamped = clampBpm(newBpm, getBpm());
        bpmInput.value = clamped;
        await pushBpm(clamped);
        updateZonesLabels();
    }

    // Starts the Rust metronome if it's not already running. The local
    // flag is resynchronized with the backend first: a failed call
    // earlier must not leave the two believing different things.
    async function ensureStarted() {
        if (running) {
            running = await invoke('is_metronome_running').catch(() => false);
            if (running) return;
        }
        resetBeatDisplay();
        await pushBpm(getBpm());
        await invoke('start_metronome');
        running = true;
    }

    // Stops the Rust metronome if no synth is playing anymore
    async function stopIfIdle() {
        if (isPlaying()) return;
        if (!running) {
            // Defensive: the backend may still run after a failed stop
            running = await invoke('is_metronome_running').catch(() => false);
            if (!running) return;
        }

        try {
            await invoke('stop_metronome');
        } catch (err) {
            console.error('Error in stop_metronome:', err);
            return;
        }
        running = false;
        resetBeatDisplay();
        onIdle?.();
    }

    function setSynced(value, bpm) {
        synced = value;
        if (value && Number.isFinite(bpm)) {
            // Display only: the backend already follows the measured tempo
            bpmInput.value = clampBpm(bpm);
        }
        bpmInput.disabled = value;
        // The seconds display of the zones value must follow the DAW's
        // measured BPM (a no-op recomputation in the other display modes)
        updateZonesLabels();
        refreshTempoState();
    }

    // A blue border around the tempo field signals that the tempo comes from
    // an external MIDI clock (the field is then read-only). The state class
    // lives on the wrapper: a disabled input ignores the pointer, so the
    // wrapper is what carries the tooltip. `title`/`aria-label` follow the
    // state, so the colour is never the only cue and the contextual help
    // (help.metronome.syncBadge) keeps working.
    function refreshTempoState() {
        const wrapper = bpmInput.closest('.bpm-input-wrapper');
        wrapper.classList.toggle('synced', synced);
        const label = t('metronome.title') + (synced ? ` — ${t('metronome.syncBadge')}` : '');
        bpmInput.setAttribute('aria-label', label);
        if (synced) {
            wrapper.title = t('metronome.syncBadge');
            wrapper.dataset.i18nTitle = 'metronome.syncBadge';
        } else {
            wrapper.removeAttribute('title');
            delete wrapper.dataset.i18nTitle;
        }
    }

    // Vertical click-and-drag on the tempo field, like the synths' numeric
    // inputs: the value previews live, the backend is told once on release
    // (through the `change` listener below). The field is disabled while a
    // DAW clock drives the tempo, which also disables the gesture.
    attachVerticalDrag(bpmInput, { min: 20, max: 300, step: 1, defaultValue: 120 });

    // Direct keyboard input: validated on blur or on "Enter"
    bpmInput.addEventListener('change', () => applyBpm(getBpm()));

    // Keyboard support: ↑/↓ arrows to increment/decrement by 1
    bpmInput.addEventListener('keydown', (event) => {
        if (event.key === 'ArrowUp') {
            event.preventDefault(); // prevents the native <input type="number"> behavior
            applyBpm(getBpm() + 1);
        } else if (event.key === 'ArrowDown') {
            event.preventDefault();
            applyBpm(getBpm() - 1);
        }
    });

    // ---- Circular beat indicator ----
    // The ring around the LED is divided into `beats_per_bar` equal portions
    // (one per beat unit of the time signature): a countdown that empties as
    // the measure elapses — the current beat is highlighted, then the
    // portions disappear one after another and the ring fills again on the
    // next downbeat. Plain SVG, no dependency. The count follows the
    // signature (3/4 → 3 portions, 7/8 → 7 portions).
    const SVG_NS = 'http://www.w3.org/2000/svg';
    const RING_OUTER = 47;
    const RING_INNER = 31;
    let beatsPerBar = 4;

    // Point of the ring at `angle` (radians) and radius `r`, in the 0..100
    // viewBox (center 50,50). 0 rad points right; -π/2 is the top, where the
    // downbeat portion starts.
    function ringPoint(angle, radius) {
        return [50 + radius * Math.cos(angle), 50 + radius * Math.sin(angle)];
    }

    function arcTo(radius, largeArc, sweep, [x, y]) {
        return `A ${radius} ${radius} 0 ${largeArc} ${sweep} ${x.toFixed(3)} ${y.toFixed(3)}`;
    }

    // Donut portion between the angles a0 and a1: outer arc, inner arc back
    // (opposite sweep → the inner edge is a hole under the nonzero rule).
    function sectorPath(a0, a1) {
        const largeArc = a1 - a0 > Math.PI ? 1 : 0;
        const [ox0, oy0] = ringPoint(a0, RING_OUTER);
        const [ox1, oy1] = ringPoint(a1, RING_OUTER);
        const [ix1, iy1] = ringPoint(a1, RING_INNER);
        const [ix0, iy0] = ringPoint(a0, RING_INNER);
        return `M ${ox0.toFixed(3)} ${oy0.toFixed(3)} `
            + `${arcTo(RING_OUTER, largeArc, 1, [ox1, oy1])} `
            + `L ${ix1.toFixed(3)} ${iy1.toFixed(3)} `
            + `${arcTo(RING_INNER, largeArc, 0, [ix0, iy0])} Z`;
    }

    // Full annulus (a single beat per bar): two half arcs per edge.
    function fullRingPath() {
        const [ox0, oy0] = ringPoint(-Math.PI / 2, RING_OUTER);
        const [oxm, oym] = ringPoint(Math.PI / 2, RING_OUTER);
        const [ix0, iy0] = ringPoint(-Math.PI / 2, RING_INNER);
        const [ixm, iym] = ringPoint(Math.PI / 2, RING_INNER);
        return `M ${ox0.toFixed(3)} ${oy0.toFixed(3)} `
            + `A ${RING_OUTER} ${RING_OUTER} 0 1 1 ${oxm.toFixed(3)} ${oym.toFixed(3)} `
            + `A ${RING_OUTER} ${RING_OUTER} 0 1 1 ${ox0.toFixed(3)} ${oy0.toFixed(3)} Z `
            + `M ${ix0.toFixed(3)} ${iy0.toFixed(3)} `
            + `A ${RING_INNER} ${RING_INNER} 0 1 0 ${ixm.toFixed(3)} ${iym.toFixed(3)} `
            + `A ${RING_INNER} ${RING_INNER} 0 1 0 ${ix0.toFixed(3)} ${iy0.toFixed(3)} Z`;
    }

    function renderBeatRing(count) {
        if (!beatRing) return;
        const step = (2 * Math.PI) / count;
        const segments = Array.from({ length: count }, (_, i) => {
            const path = document.createElementNS(SVG_NS, 'path');
            const a0 = -Math.PI / 2 + i * step;
            path.setAttribute('d', count === 1 ? fullRingPath() : sectorPath(a0, a0 + step));
            path.setAttribute('class', i === 0 ? 'beat-segment downbeat' : 'beat-segment');
            return path;
        });
        beatRing.replaceChildren(...segments);
    }

    // Duration of one beat unit, in ms: the engine tempo counts quarter
    // notes, and one beat unit is the signature's denominator note (4/4 → a
    // quarter, 7/8 → an eighth). Paces the fade-out of the current portion so
    // it reaches zero exactly when the next beat starts.
    function beatDurationMs() {
        const denominator = Number(denominatorSelect?.value) || 4;
        return (60000 / getBpm()) * (4 / denominator);
    }

    // Countdown: the portions before the current beat are gone (they have
    // elapsed), the current beat is highlighted and fades out over its own
    // duration, and the later ones stay lit.
    function highlightBeat(beatInBar) {
        if (!beatRing) return;
        const beatMs = beatDurationMs();
        beatRing.querySelectorAll('.beat-segment').forEach((segment, i) => {
            segment.classList.toggle('gone', i < beatInBar);
            if (i === beatInBar) {
                segment.classList.add('current');
                // (Re)start the fade-out timed to the beat: setting the
                // duration then re-adding `.fading` (with a reflow between)
                // restarts it on every beat.
                segment.style.animationDuration = `${beatMs}ms`;
                segment.classList.remove('fading');
                void segment.getBoundingClientRect();
                segment.classList.add('fading');
            } else {
                segment.classList.remove('current', 'fading');
                segment.style.animationDuration = '';
            }
        });
    }

    // Sets the number of portions from the time signature (also fed by every
    // beat event, so it self-corrects live). Builds the ring at rest: every
    // portion visible, with no highlight nor fade until the first beat.
    function setBeatsPerBar(count) {
        const n = Math.max(1, Math.min(16, Math.round(Number(count) || 4)));
        if (n === beatsPerBar && beatRing?.childElementCount === n) return;
        beatsPerBar = n;
        renderBeatRing(n);
        beatRing?.querySelectorAll('.beat-segment').forEach(segment => {
            segment.classList.remove('current', 'fading', 'gone');
            segment.style.animationDuration = '';
        });
    }

    // A flash of every armed synth's play button, on the beat: the blinking
    // follows the real beat, not a free-running CSS animation. Armed scene
    // buttons pulse the same way.
    function pulseArmedSynths() {
        document
            .querySelectorAll('.synth-play.armed, .synth-tab-play.armed, .scene-play.armed')
            .forEach(btn => {
                btn.classList.add('pulse');
                setTimeout(() => btn.classList.remove('pulse'), 120);
            });
    }

    // Applies a beat to the whole display (ring, LED, armed-synth pulse).
    // Idempotent per beat: the lead may have shown it already (scheduled
    // ahead), in which case the authoritative tick is a no-op. Ordered by
    // the event sequence (see isNewerBeat), which survives a signature change.
    function applyBeat(seq, beatInBar, beats) {
        if (!isNewerBeat(lastShownSeq, seq)) return;
        if (Number.isFinite(seq)) lastShownSeq = seq;
        if (Number.isFinite(beats)) setBeatsPerBar(beats);
        if (Number.isFinite(beatInBar)) highlightBeat(beatInBar);
        metronomeLed.classList.add('active');
        setTimeout(() => metronomeLed.classList.remove('active'), 100);
        pulseArmedSynths();
    }

    // Forgets the displayed beat and drops any pending lead draw: the event
    // sequence restarts at 0 on every (re)start, and a draw scheduled before
    // a stop must not fire afterwards.
    function resetBeatDisplay() {
        lastShownSeq = -1;
        lead.cancelAll();
    }

    // Lights the beat slightly ahead of the sound, like the synth cursors:
    // the backend announces the next beat (`metronome-upcoming`) with its due
    // instant and this draws it at `due - cursor_lead_ms`.
    const lead = createMetronomeLead({ draw: applyBeat });
    lead.clock.start();

    // Listens to the beat events emitted by the Rust backend: one per beat
    // of the time signature, carrying the position in the measure. The tick is
    // authoritative and corrects the lead if its announcement was lost.
    listen('metronome-tick', (event) => {
        const { seq, beat_in_bar: beatInBar, beats_per_bar: beats } = event.payload ?? {};
        applyBeat(seq, beatInBar, beats);
    });

    // DAW sync: while an external MIDI clock (24 ppqn) streams in, the
    // metronome follows it and the tempo controls are disabled — the backend
    // pushes the measured BPM so the display keeps showing the DAW's tempo.
    // The clock mode itself is a config-file setting with no UI (see README).
    listen('metronome-sync', (event) => {
        const { synced: s, bpm } = event.payload ?? {};
        if (s !== undefined) setSynced(Boolean(s), Number(bpm));
    });

    // Initial label (the field has no accessible name otherwise); the sync
    // state updates it from the events.
    refreshTempoState();

    return {
        getBpm,
        setBpm,
        getInput: () => bpmInput,
        ensureStarted,
        stopIfIdle,
        markStopped: () => { running = false; resetBeatDisplay(); },
        // Resynchronizes the local flag with the engine without starting or
        // stopping anything: a reloaded page adopts a metronome that kept
        // running for the synths the backend is still playing.
        syncRunning: async () => {
            running = await invoke('is_metronome_running').catch(() => false);
            return running;
        },
        isRunning: () => running,
        refreshTempoState,
        setBeatsPerBar,
        setLeadMs: lead.setLeadMs,
    };
}

// Global time signature: the frame the per-synth accent patterns are read
// against. The backend persists it and applies it live (the metronome reads
// it on every wake); changing it re-renders the synths' accent grids, whose
// number of slots follows the signature's numerator. Entered directly as a
// numerator (1–16) and a denominator (1/2/4/8/16).

const TIME_SIGNATURE_MAX_NUMERATOR = 16;

export function createTimeSignature({ onSignatureChange } = {}) {
    const { invoke } = window.__TAURI__.core;

    const numeratorInput = document.querySelector('#time-signature-numerator');
    const denominatorSelect = document.querySelector('#time-signature-denominator');

    // The signature in force, as an "n/d" string (numerator clamped to 1–16).
    function currentValue() {
        const numerator = Math.min(
            Math.max(Number(numeratorInput.value) || 1, 1), TIME_SIGNATURE_MAX_NUMERATOR);
        return `${numerator}/${denominatorSelect.value}`;
    }

    function push() {
        invoke('set_time_signature', { timeSignature: currentValue() })
            .catch(err => console.error('Error in set_time_signature:', err));
        onSignatureChange?.(currentValue());
    }

    // Applies the persisted value without echoing it back (already stored).
    function hydrate(value) {
        if (!value) return;
        const [n, d] = String(value).split('/');
        if (n) {
            numeratorInput.value = String(
                Math.min(Math.max(Number(n) || 4, 1), TIME_SIGNATURE_MAX_NUMERATOR));
        }
        if (d && denominatorSelect.querySelector(`option[value="${CSS.escape(d)}"]`)) {
            denominatorSelect.value = d;
        }
    }

    // Vertical click-and-drag on the numerator, like the BPM field: the value
    // previews live and is committed once on release (through the `change`
    // listener below). An empty field starts from 4.
    attachVerticalDrag(numeratorInput, {
        min: 1, max: TIME_SIGNATURE_MAX_NUMERATOR, step: 1, defaultValue: 4,
    });

    numeratorInput.addEventListener('change', push);
    denominatorSelect.addEventListener('change', push);

    return { hydrate, getValue: currentValue };
}

// Global launch quantization: the segmented Off | Beat | Bar control of the
// synth-list header. The backend owns the value (engine state, saved with
// the session); this only reflects it and pushes the user's choice. Changing
// it is a session change, so it marks the session dirty.

const LAUNCH_MODES = ['off', 'beat', 'bar'];

export function createLaunchQuantize() {
    const { invoke } = window.__TAURI__.core;

    const buttons = Array.from(document.querySelectorAll('.launch-quantize-btn'));
    let mode = 'beat';

    // Reflects a mode without pushing it back (startup, session load).
    function hydrate(value) {
        mode = LAUNCH_MODES.includes(value) ? value : 'beat';
        buttons.forEach(btn => {
            const active = btn.dataset.mode === mode;
            btn.classList.toggle('active', active);
            btn.setAttribute('aria-pressed', String(active));
        });
    }

    function select(next) {
        if (!LAUNCH_MODES.includes(next) || next === mode) return;
        hydrate(next);
        appEvents.emit('session-dirty');
        invoke('set_launch_quantize', { mode: next })
            .catch(err => console.error('Error in set_launch_quantize:', err));
    }

    buttons.forEach(btn => btn.addEventListener('click', () => select(btn.dataset.mode)));

    return { hydrate, getMode: () => mode };
}
