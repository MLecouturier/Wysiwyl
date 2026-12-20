// Highlight: the three-state control of a synth card that paints, over the
// image, what the synth will play for every pixel of the grid (see
// highlight-model.js for the state itself, and the Rust `highlight` module
// for the rendering).
//
// Its control is the Zones section title — a button dressed as a section
// title, with the state's glyph next to the label — so the zones row keeps
// its room for the selection readouts. The control cycles Off → Note → Rhythm,
// skipping the rhythm picture when it would say nothing (a single note length
// paints one flat shade) or when the play pattern drives the reading instead;
// a mode that stops being available is dropped on the spot (see
// refreshHighlightState). The buffer is computed by the backend at the *grid*
// resolution and painted on #note-highlight-overlay, a canvas stacked between
// the image and the zone overlays, sized and positioned like the image
// surfaces (image/zoom.js) so it follows the viewer's zoom for free. The
// canvas never receives pointer events: zone selection keeps working over it.
//
// Refresh policy: while a mode is active, every change that alters what the
// synth would play re-requests the picture — the image (adjustments, crop,
// rotation, transform, the image LFO renders, all folded into
// `viewer-image-changed`) and the synth's parameters (range, scale, tonic,
// mapping, hue shift including its LFO, note lengths). Requests are throttled
// on the animation frame and never overlap: one call in flight at most, the
// last state won. The picture is never sent to the projection window.

import { t } from '../core/i18n.js';
import { appEvents, viewer } from '../core/state.js';
import { decodePixelResponse } from '../core/utils.js';
import {
    createHighlightStore, highlightIcon, highlightTitleKey,
    isHighlightAvailable, nextHighlightMode,
} from './highlight-model.js';

// Deferred so importing this module does not touch the Tauri globals.
const invoke = (...args) => window.__TAURI__.core.invoke(...args);

const store = createHighlightStore();

let canvas = null;      // #note-highlight-overlay (lazy: queried on first use)
let context = null;
let frame = 0;          // pending requestAnimationFrame id (0 = none)
let inFlight = false;   // a computation is on its way back
let stale = false;      // the state changed while it was in flight
let initialized = false;

// ---------- DOM ----------

function canvasElement() {
    if (!canvas) {
        canvas = document.querySelector('#note-highlight-overlay');
        context = canvas?.getContext('2d') ?? null;
    }
    return canvas;
}

function hideCanvas() {
    canvasElement()?.classList.add('hidden');
}

// The state currently worth showing: the active synth's highlighted mode,
// and only while the grid itself is on screen (a live transform preview shows
// another image, so the picture would land at the wrong scale).
function displayedState() {
    if (!viewer.hasImage || viewer.transformPreviewPixels) return null;
    return store.active();
}

function paint({ width, height, rgba }) {
    const element = canvasElement();
    if (!element || !context || !width || !height) return;
    if (element.width !== width || element.height !== height) {
        element.width = width;
        element.height = height;
    }
    context.putImageData(new ImageData(rgba, width, height), 0, 0);
    element.classList.remove('hidden');
}

// ---------- Request loop ----------

// The picture is a full-grid buffer: re-computing it faster than a few times a
// second is pointless. Callers that invalidate it on a hot path (a hue-shift
// LFO pushes every tick) set a floor, so the request rate stays bounded; a
// user edit passes none and is served immediately.
let requestFloorMs = 0;
let lastRequestAt = 0;
let throttleTimer = 0;

function schedule() {
    if (frame !== 0 || throttleTimer !== 0) return;
    if (requestFloorMs > 0) {
        const wait = lastRequestAt + requestFloorMs - performance.now();
        if (wait > 0) {
            throttleTimer = setTimeout(() => {
                throttleTimer = 0;
                schedule();
            }, wait);
            return;
        }
    }
    frame = requestAnimationFrame(() => {
        frame = 0;
        requestHighlight();
    });
}

async function requestHighlight() {
    const current = displayedState();
    if (!current) {
        hideCanvas();
        return;
    }
    if (inFlight) {
        stale = true; // the answer being computed is already outdated
        return;
    }
    inFlight = true;
    lastRequestAt = performance.now();
    requestFloorMs = 0; // a caller re-arms it on its next invalidation
    try {
        const buffer = await invoke('get_synth_highlight_buffer', {
            id: current.id,
            mode: current.mode,
        });
        const latest = displayedState();
        if (!latest || latest.id !== current.id || latest.mode !== current.mode) {
            // Turned off, other synth or other mode meanwhile: drop it and
            // re-run for the current state.
            stale = latest !== null;
            if (!latest) hideCanvas();
            return;
        }
        paint(decodePixelResponse(buffer));
    } catch (err) {
        // No image on the backend yet (or one being rebuilt): nothing to
        // show. Anything else is a real error worth reporting.
        if (err?.code !== 'no_processed_image') {
            console.error('Error in get_synth_highlight_buffer:', err);
        }
        hideCanvas();
    } finally {
        inFlight = false;
        if (stale) {
            stale = false;
            schedule();
        }
    }
}

/// Re-requests the picture: called by every change that alters what the
/// highlighted synth would play. A no-op when nothing is highlighted, and when
/// the change concerns another synth (only one picture exists at a time).
/// `id` is omitted by the global changes (a config reload) that affect every
/// synth. `minIntervalMs` sets a floor between two requests for hot-path
/// callers (a hue-shift LFO); user edits leave it at 0 and are immediate.
export function invalidateHighlight(id, { minIntervalMs = 0 } = {}) {
    const active = store.active();
    if (!active) return;
    if (id !== undefined && Number(id) !== active.id) return;
    if (minIntervalMs > requestFloorMs) requestFloorMs = minIntervalMs;
    schedule();
}

// ---------- The Zones title control ----------

// The rhythm picture only makes sense when the pixel durations vary (two note
// lengths or more) and drive the reading. With the play pattern on, the steps
// — rests included — decide the sequence, so a map of the pixel durations would
// describe a reading the synth does not follow. The card is the source of
// truth: its explicit normal-mode lengths (el._normalLengths, see
// synth/note-lengths.js; the buttons are only their reflection) and its
// .play-pattern-on marker.
function rhythmAvailable(el) {
    if (el.classList.contains('play-pattern-on')) return false;
    if (Array.isArray(el._normalLengths)) return el._normalLengths.length >= 2;
    return el.querySelectorAll('.note-length-btn.active').length >= 2;
}

/// Reflects a card's highlight state on the Zones title, which is its control:
/// the state glyph, the active look, `aria-pressed` (a three-state toggle uses
/// "mixed" for the middle one) and the state text as tooltip / accessible name.
/// The `data-i18n-title` key stays in sync with the state shown, so a locale
/// change and the contextual help both resolve the right text; the accessible
/// name keeps the visible label ("Zones") as a prefix, so the control stays
/// reachable by its own name.
export function syncHighlightButton(el) {
    const btn = el?.querySelector('.synth-zones-title');
    if (!btn) return;
    const mode = store.get(Number(el.dataset.synthId));
    const key = highlightTitleKey(mode);
    const label = t(key);
    btn.classList.toggle('active', mode !== 'off');
    btn.setAttribute('aria-pressed',
        mode === 'off' ? 'false' : (mode === 'note' ? 'true' : 'mixed'));
    btn.dataset.i18nTitle = key;
    btn.title = label;
    btn.setAttribute('aria-label', `${t('synth.zonesLabel')} — ${label}`);
    const glyph = btn.querySelector('.material-symbols-outlined');
    if (glyph) glyph.textContent = highlightIcon(mode);
}

export function syncAllHighlightButtons() {
    document.querySelectorAll('.synth-block').forEach(syncHighlightButton);
}

/// Wires the Zones title of a freshly built card: it is the highlight control.
export function wireHighlightButton(el) {
    const btn = el?.querySelector('.synth-zones-title');
    if (!btn) return;
    // The id is read from the card at click time: it follows the renumbering.
    // The cycle only offers the modes the card can show (the rhythm picture is
    // skipped while it would paint a flat shade or fight the play pattern).
    btn.addEventListener('click', () => {
        const id = Number(el.dataset.synthId);
        store.set(id, nextHighlightMode(store.get(id), { rhythm: rhythmAvailable(el) }));
        syncAllHighlightButtons();
        schedule();
    });
    syncHighlightButton(el);
}

/// Drops the highlight when its mode stops being available — the rhythm
/// picture once a single note length is left or the play pattern starts. The
/// card changed under it, so it must not keep showing a picture that says
/// nothing or that the synth does not follow. A no-op otherwise, so the
/// callers can hook it wherever those settings change.
export function refreshHighlightState(el) {
    if (!el?.dataset.synthId) return;
    const id = Number(el.dataset.synthId);
    const mode = store.get(id);
    if (mode === 'off' || isHighlightAvailable(mode, { rhythm: rhythmAvailable(el) })) {
        return;
    }
    store.forget(id);
    syncAllHighlightButtons();
    schedule();
}

// ---------- Lifecycle ----------

/// A card became the active one: only it may carry a highlight, so every
/// other synth's title goes back to Off (and the canvas with them).
export function onSynthActivated(id) {
    const keep = Number(id);
    const others = store.entries().filter(([otherId]) => otherId !== keep);
    if (others.length === 0) return;
    others.forEach(([otherId]) => store.forget(otherId));
    syncAllHighlightButtons();
    schedule();
}

/// A synth left the stack: its highlight goes with it.
export function onSynthRemoved(id) {
    if (store.get(id) === 'off') return;
    store.forget(id);
    schedule();
}

/// Follows the id renumbering (see cards.js's renumberSynthIds).
export function rekeyHighlights(order) {
    if (store.size() === 0) return;
    store.rekey(order);
    syncAllHighlightButtons();
    schedule();
}

/// Back to Off everywhere (a new document, a session load): the buttons are
/// rebuilt from scratch right after, so only the shared state and the canvas
/// matter here.
export function resetHighlights() {
    store.clear();
    stale = false;
    hideCanvas();
}

/// Registers the refresh triggers. Called once by the application root.
export function initHighlights() {
    if (initialized) return;
    initialized = true;
    // Every image change the synth reads goes through this event (adjustments,
    // crop, rotation, transform, renders driven by an image LFO).
    appEvents.on('viewer-image-changed', invalidateHighlight);
    // The titles' tooltips are re-translated with the cards themselves (their
    // data-i18n-title names the state shown), but the accessible name, which
    // pairs the section label with the state, is composed here.
    window.addEventListener('locale-changed', syncAllHighlightButtons);
}
