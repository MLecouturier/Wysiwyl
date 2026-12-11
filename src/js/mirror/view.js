// Projection mirror window: display-only twin of the main image viewer.
// The main window pushes the viewer state through Tauri events: both
// image snapshots (original + processed grid, always stacked), the
// layer order ("Show original" toggle), the active masking effect and
// its options, the zone snapshot and the playhead cursors. This page
// renders them with the same shared code (geometry.js, effects.js) so
// the projection matches the main viewer exactly.
//
// Layer stack (bottom to top): the #mirror-bottom canvas with the surface
// that is not on top, the #mirror-top canvas with the top surface masked by
// the active effect (alpha mask composited with 'destination-in' — the holes
// reveal the bottom canvas underneath), the #trail-overlay canvas with the
// effect's colored layer (blended in 'screen' mode), then the zones and the
// cursors. Both surfaces are drawn from the same decoded snapshot (no second
// decode, no data URL in the DOM). Everything runs in this window: the IPC
// only carries state changes; an animated effect keeps a
// requestAnimationFrame loop, a non-animated one is repainted on each cursor
// tick.
import { computeZoomedLayout, drawZones, drawCursorCell, MUTE_GLYPH } from '../core/geometry.js';
import { decodePixelResponse } from '../core/utils.js';
import {
    effectOrDefault, defaultOptions, sanitizeOptions, updateTrail, clearTrails, gridChanged,
} from './effects.js';
import { createCursorLead } from '../synth/cursor-lead.js';

const { emit, listen } = window.__TAURI__.event;
const { invoke } = window.__TAURI__.core;
const { getCurrentWindow } = window.__TAURI__.window;

const bottomCanvas  = document.querySelector('#mirror-bottom');
const topCanvas    = document.querySelector('#mirror-top');
const trailCanvas  = document.querySelector('#trail-overlay');
const overlay       = document.querySelector('#pixel-overlay');
const cursorOverlay = document.querySelector('#cursor-overlay');
const bottomCtx = bottomCanvas.getContext('2d');
const topCtx = topCanvas.getContext('2d');
const trailCtx = trailCanvas.getContext('2d');

// Offscreen mask canvas: the active effect paints its alpha mask here
// (opaque = keep the top layer, holes = reveal the bottom one), the
// top layer is then composited against it.
const maskCanvas = document.createElement('canvas');
const maskCtx = maskCanvas.getContext('2d');

let gridW = 0;
let gridH = 0;
let zoneData   = null; // last { showZones, synths } snapshot
let cursorData = null; // last { cursors } snapshot

// Cursor lead: the mirror schedules the playhead slightly ahead of the sound
// itself, from the `synth-pixel-upcoming` announcements and its own clock
// calibration (see synth/cursor-lead.js) — no extra main → mirror hop for the
// anticipation. The relayed `mirror:cursors` (authoritative, on each tick)
// still corrects, and `updateTrail` ignores a repeated cell, so the two paths
// never double-record.
const cursorLead = createCursorLead({ draw: drawCursorAhead });

// Paints an announced pixel on the mirror's cursor layer: updates the entry
// the main window already published for this synth (keeping its color / muted
// flag), then repaints. A synth absent from the snapshot (not playing) is
// ignored — the authoritative relay owns its removal. The announcement may
// only carry a play-pattern step (a rest): the mirror has no cards, so there
// is nothing to draw then.
function drawCursorAhead(id, cursor, w, h) {
    if (cursor === null || cursor === undefined) return;
    if (!cursorData) return;
    const entry = cursorData.find(c => c.id === id);
    if (!entry) return;
    if (entry.cursor === cursor && (entry.w ?? gridW) === w && (entry.h ?? gridH) === h) return;
    entry.cursor = cursor;
    entry.w = w;
    entry.h = h;
    applyCursors(cursorData);
}

// Viewer zoom/pan mirrored from the main window: the same magnification
// factor and center fraction, applied to this window's own viewer size
// (the windows have different aspect ratios, so the visible region is
// proportionally equivalent rather than pixel-identical).
let zoomState = { zoom: 1, centerX: 0.5, centerY: 0.5 };

// Zoom-aware layout of the image inside a viewer of the given dimensions:
// the mirror equivalent of the main viewer's computeZoomedLayout calls.
function layoutIn(viewW, viewH, gw, gh) {
    return computeZoomedLayout(
        viewW, viewH, gw, gh,
        zoomState.zoom, zoomState.centerX, zoomState.centerY,
    );
}

// Display rect of BOTH stacked surfaces: the grid is the reference
// geometry, exactly like the zones, the cursors and the effect masks (all
// expressed in grid cells) and like the main viewer, which sizes both its
// surfaces to the processed layout (see image/zoom.js). The surfaces must
// therefore NOT be laid out on their own pixel dimensions: the grid render
// is quantized (rows = round(origH * gridW / origW), see
// image_processing.rs), so its aspect ratio differs slightly from the
// original's — one layout per surface made the original overhang the grid
// symmetrically, on either side (more as the grid gets coarser and as the
// zoom magnifies the gap). The surface dimensions are only a fallback until
// the grid dims are known: a fresh mirror receives the original snapshot
// before the grid one.
function displayLayout(viewW, viewH, surface) {
    return layoutIn(viewW, viewH, gridW || surface.w, gridH || surface.h);
}

// The two stacked surfaces: a decoded <img> plus its display flags.
// Which one feeds the top canvas (the other feeds the bottom <img>)
// follows the layer order pushed by the main window.
const surfaces = { original: null, processed: null };
const surfaceTokens = { original: 0, processed: 0 }; // discards superseded decodes

let topLayer = 'processed'; // 'processed' | 'original'
let effectDef = effectOrDefault(null);   // active effect definition (registry)
let effectOptions = {};                  // its sanitized option values
let effectExcluded = new Set();          // synths the effect does not apply to

let rafId = 0; // animation loop handle (animated effects only)

// Draws the zones received from the main window on the overlay when the
// mirror toggle is on. The filtering (every synth, only those whose eye
// button is active, or nothing) happens on the main window's side: the
// mirror renders exactly what it receives.
function drawZonesOverlay() {
    const ctx = overlay.getContext('2d');
    ctx.clearRect(0, 0, overlay.width, overlay.height);
    if (!zoneData || !zoneData.showZones) return;
    const layout = layoutIn(overlay.width, overlay.height, gridW, gridH);
    if (!layout) return;
    for (const synth of zoneData.synths) {
        drawZones(ctx, layout, synth);
    }
}

// Playhead cursors live on their own layer, above the zones — same
// stacking as the main viewer. Each cursor carries the grid dimensions
// it was computed on, so a column-count change mid-playback never
// misplaces a cursor while the image snapshot catches up.
function drawCursorsOverlay() {
    const ctx = cursorOverlay.getContext('2d');
    ctx.clearRect(0, 0, cursorOverlay.width, cursorOverlay.height);
    if (!cursorData) return;
    for (const c of cursorData) {
        const layout = layoutIn(cursorOverlay.width, cursorOverlay.height, c.w || gridW, c.h || gridH);
        if (!layout) continue;
        drawCursorCell(ctx, layout, c);
    }
}

// Single entry point for a new set of playhead positions: the authoritative
// relay and the cursor lead both go through it, so the cursor layer and the
// effect trail are always repainted from the same update — a mask hole or a
// frontline cell can never lag the playhead drawn on screen.
function applyCursors(cursors) {
    cursorData = cursors;
    updateTrail(cursors);
    drawCursorsOverlay();
    stateChanged(); // the cursor ticks feed every effect, animated or not
}

// Two <img> elements, alternated: the one currently displayed is never reused
// while it is on screen (setting its src would blank it until the next decode)
// and no Image is allocated per push — the LFO-modulated repaints push a new
// snapshot ~30 times a second. Only the original surface uses them: the grid
// render arrives as raw pixels and is painted into a canvas (see pullGrid).
const surfaceImages = {
    original: [new Image(), new Image()],
};

// Loading of a pushed snapshot into its surface. The decode is asynchronous
// (img.decode, which also keeps drawImage from decoding synchronously); a
// token discards a push superseded before its decode completed.
function setSurface(name, { src, lossy }) {
    const token = ++surfaceTokens[name];
    const current = surfaces[name]?.img;
    const pool = surfaceImages[name];
    const img = pool.find(el => el !== current) ?? pool[0];
    img.src = src;
    img.decode()
        .then(() => {
            if (surfaceTokens[name] !== token) return; // superseded
            surfaces[name] = { img, lossy, w: img.naturalWidth, h: img.naturalHeight };
            stateChanged();
        })
        .catch(err => {
            if (surfaceTokens[name] !== token) return; // aborted by a newer push
            console.error(`Error while decoding the mirror's ${name} surface:`, err);
        });
}

// Grid render: pulled from the backend as raw RGBA (12-byte header + flat
// pixels, see image_processing::mirror_grid) and painted into a canvas.
// This used to be a PNG data URL pushed through the event bus and decoded by
// an <img> on every LFO frame — the single most expensive thing the projection
// did. Two pooled canvases, alternated like the <img>s above, so the one being
// displayed is never painted over.
const gridCanvases = [document.createElement('canvas'), document.createElement('canvas')];
let gridToken = 0;
let gridPulling = false;
let gridAgain = false;

async function pullGrid() {
    // One pull at a time; a signal arriving meanwhile is replayed once, so the
    // latest grid always lands without queueing a burst.
    if (gridPulling) {
        gridAgain = true;
        return;
    }
    gridPulling = true;
    const token = ++gridToken;
    try {
        const buf = await invoke('mirror_grid');
        if (token !== gridToken) return; // superseded by a newer signal
        const { width, height, rgba } = decodePixelResponse(buf);
        if (!width || !height) return;
        const current = surfaces.processed?.img;
        const canvas = gridCanvases.find(c => c !== current) ?? gridCanvases[0];
        if (canvas.width !== width) canvas.width = width;
        if (canvas.height !== height) canvas.height = height;
        canvas.getContext('2d').putImageData(new ImageData(rgba, width, height), 0, 0);
        surfaces.processed = { img: canvas, lossy: false, w: width, h: height };
        stateChanged();
    } catch (err) {
        // The grid is being rebuilt (an image change) or none is loaded: the
        // next signal repaints it.
        if (err?.code !== 'no_image_loaded' && err?.code !== 'image_changed') {
            console.error('Error while pulling the mirror grid:', err);
        }
    } finally {
        gridPulling = false;
        if (gridAgain) {
            gridAgain = false;
            pullGrid();
        }
    }
}

// Paints the active effect's mask (viewport-sized) and returns the mask
// canvas, or null when the effect keeps the top layer opaque (no
// painter). Needs both surfaces: unmasking without a bottom layer would
// punch holes into the mirror's background.
function paintMask(w, h) {
    if (!effectDef.paintMask) return null;
    if (topLayer === 'original' ? !surfaces.processed : !surfaces.original) return null;
    if (maskCanvas.width !== w) maskCanvas.width = w;
    if (maskCanvas.height !== h) maskCanvas.height = h;
    maskCtx.clearRect(0, 0, w, h);
    effectDef.paintMask(maskCtx, {
        cursors: cursorData,
        viewW: w,
        viewH: h,
        gridW,
        gridH,
        zoom: zoomState.zoom,
        centerX: zoomState.centerX,
        centerY: zoomState.centerY,
        options: effectOptions,
        time: performance.now(),
        excluded: effectExcluded,
    });
    return maskCanvas;
}

// Colored layer of an effect (the drag effect's synth-colored trail):
// the overlay canvas is blended against the stack below in 'screen' mode
// (see mirror.scss), so a tint brightens the reveal instead of hiding
// it. Cleared and repainted on every render, like the mask; only effects
// declaring a paintOverlay draw anything, and only while the effect is
// fully active (both surfaces stacked).
function paintTrail(active) {
    trailCtx.clearRect(0, 0, trailCanvas.width, trailCanvas.height);
    if (!active || !effectDef.paintOverlay) return;
    effectDef.paintOverlay(trailCtx, {
        viewW: trailCanvas.width,
        viewH: trailCanvas.height,
        gridW,
        gridH,
        zoom: zoomState.zoom,
        centerX: zoomState.centerX,
        centerY: zoomState.centerY,
        options: effectOptions,
        excluded: effectExcluded,
    });
}

// Top layer: the surface named by the layer order, drawn into the display
// rect (crisp cells for the grid render, smooth for photographic content)
// then composited against the effect's mask.
function renderTop() {
    const w = topCanvas.width;
    const h = topCanvas.height;
    topCtx.clearRect(0, 0, w, h);
    paintTrail(false); // cleared up front; repainted once the mask is known

    const top = surfaces[topLayer];
    if (!top || !w || !h) return;

    const layout = displayLayout(w, h, top);
    if (!layout) return;

    const mask = paintMask(w, h);
    topCtx.imageSmoothingEnabled = top.lossy;
    topCtx.drawImage(top.img, layout.offsetX, layout.offsetY, layout.renderW, layout.renderH);
    if (mask) {
        topCtx.globalCompositeOperation = 'destination-in';
        topCtx.drawImage(maskCanvas, 0, 0);
        topCtx.globalCompositeOperation = 'source-over';
        paintTrail(true);
    }
}

// What the bottom canvas currently shows (surface identity + geometry): the
// cursor ticks call stateChanged at playback rate while the bottom layer is
// static between snapshots, and redrawing a full-viewport canvas on each of
// them would be wasted work.
let drawnBottom = null;

// Bottom layer: the other surface, drawn on its own canvas from the snapshot
// the top layer already decoded — no second decode of the same PNG, and no
// multi-megabyte data URL in the DOM (the plain <img> it replaces re-decoded
// every LFO frame). The layout is the shared display rect (see
// displayLayout), so the masked holes reveal the right cells underneath.
function renderBottom() {
    const w = bottomCanvas.width;
    const h = bottomCanvas.height;

    // No `hidden` class on the bottom canvas: a cleared canvas is invisible
    // anyway, and a display:none one would report a 0×0 size to the resize
    // pass above (its bitmap would never grow).
    const bottom = topLayer === 'original' ? surfaces.processed : surfaces.original;
    if (!bottom) {
        if (drawnBottom) {
            bottomCtx.clearRect(0, 0, w, h);
            drawnBottom = null;
        }
        return;
    }

    const z = zoomState;
    // The grid dimensions belong to the key: a column-count change moves the
    // shared display rect while the bottom surface (and the viewer) stays
    // the same, so leaving them out would skip the repaint.
    if (drawnBottom
        && drawnBottom.surface === bottom
        && drawnBottom.w === w && drawnBottom.h === h
        && drawnBottom.gridW === gridW && drawnBottom.gridH === gridH
        && drawnBottom.zoom === z.zoom
        && drawnBottom.cx === z.centerX && drawnBottom.cy === z.centerY) return;

    const layout = displayLayout(w, h, bottom);
    if (!layout) return; // 0×0 canvas: retried on the next resize
    bottomCtx.clearRect(0, 0, w, h);
    bottomCtx.imageSmoothingEnabled = bottom.lossy;
    bottomCtx.drawImage(bottom.img, layout.offsetX, layout.offsetY, layout.renderW, layout.renderH);
    drawnBottom = {
        surface: bottom, w, h, gridW, gridH,
        zoom: z.zoom, cx: z.centerX, cy: z.centerY,
    };
}

// The animation loop runs only while the active effect animates on its
// own AND there is something to animate: cursors to unmask, both
// surfaces stacked. Everything else (new snapshot, layer swap, option
// change, a cursor tick of a non-animated effect) is a single render.
function animationActive() {
    return effectDef.animated && !!effectDef.paintMask &&
        (cursorData?.length ?? 0) > 0 &&
        surfaces.original !== null && surfaces.processed !== null;
}

// Repaints once and keeps the loop in sync with the animation
// conditions (start it if needed, stop it as soon as they lapse).
function stateChanged() {
    if (rafId && !animationActive()) {
        cancelAnimationFrame(rafId);
        rafId = 0;
    }
    renderTop();
    renderBottom();
    if (!rafId && animationActive()) rafId = requestAnimationFrame(loop);
}

function loop() {
    rafId = animationActive() ? requestAnimationFrame(loop) : 0;
    renderTop(); // the bottom layer is static between state changes
}

function resizeOverlay() {
    overlay.width  = overlay.offsetWidth;
    overlay.height = overlay.offsetHeight;
    cursorOverlay.width  = cursorOverlay.offsetWidth;
    cursorOverlay.height = cursorOverlay.offsetHeight;
    trailCanvas.width  = trailCanvas.offsetWidth;
    trailCanvas.height = trailCanvas.offsetHeight;
    bottomCanvas.width  = bottomCanvas.offsetWidth;
    bottomCanvas.height = bottomCanvas.offsetHeight;
    topCanvas.width  = topCanvas.offsetWidth;
    topCanvas.height = topCanvas.offsetHeight;
    drawZonesOverlay();
    drawCursorsOverlay();
    stateChanged();
}

listen('mirror:original', (event) => {
    setSurface('original', event.payload);
});

// The processed grid is re-pushed on every re-render, including the ~30 fps
// LFO-modulated repaints during playback: only a genuine grid *change*
// invalidates the recorded cells. A plain repaint keeps the trails (and the
// frontline's movement axis) intact; after a reshape the trail is re-seeded
// from the current cursors so the effect reappears at once.
listen('mirror:image', (event) => {
    const reshaped = gridChanged(gridW, gridH, event.payload.gridW, event.payload.gridH);
    gridW = event.payload.gridW;
    gridH = event.payload.gridH;
    if (reshaped) {
        clearTrails();
        if (cursorData) updateTrail(cursorData);
    }
    // The pixels themselves are pulled from the backend (raw RGBA): the event
    // only says the grid changed.
    pullGrid();
    if (reshaped) {
        // The overlays live in grid space: only a dimension change moves
        // them — a plain repaint leaves the zone and cursor layers alone
        // instead of repainting them ~30 times a second.
        drawZonesOverlay();
        drawCursorsOverlay();
    }
});

listen('mirror:layers', (event) => {
    topLayer = event.payload.top === 'original' ? 'original' : 'processed';
    stateChanged();
});

listen('mirror:effect', (event) => {
    const nextDef = effectOrDefault(event.payload.effect);
    // Only a genuine effect switch starts from an empty trail: the
    // option-only pushes (throttled, deduplicated upstream) must not
    // wipe the trail mid-playback.
    if (nextDef.id !== effectDef.id) clearTrails();
    effectDef = nextDef;
    // Every push carries the full option set of the effect; sanitize
    // again here and layer the registry defaults underneath, so a
    // payload with missing keys can never reach the painter. The
    // excluded synths ride along as ids (rekeyed by the main window
    // on every id renumbering).
    effectOptions = {
        ...defaultOptions(effectDef),
        ...sanitizeOptions(effectDef, event.payload.options),
    };
    effectExcluded = new Set(event.payload.excluded ?? []);
    stateChanged();
});

listen('mirror:zones', (event) => {
    zoneData = event.payload;
    drawZonesOverlay();
});

listen('mirror:cursors', (event) => {
    applyCursors(event.payload.cursors);
});

// Synth id renumbering: this window's lead keeps its own per-synth
// announcement sequences, so they follow the backend ids too.
listen('mirror:renumbered', (event) => cursorLead.rekey(event.payload.order));

// Viewer zoom/pan mirrored from the main window: every layout consumer
// (both surfaces, the zone and cursor overlays, the effect masks) reads
// it through layoutIn, so a repaint of the whole stack is enough.
listen('mirror:zoom', (event) => {
    zoomState = {
        zoom: event.payload.zoom,
        centerX: event.payload.centerX,
        centerY: event.payload.centerY,
    };
    drawZonesOverlay();
    drawCursorsOverlay();
    stateChanged();
});

// The mirror's DOM contains no musical characters, so the Noto Music
// font (loaded on demand via unicode-range) is never fetched — and
// canvas fillText does not trigger a deferred font download either:
// it silently falls back to a system font, which renders the mute rest
// glyph with the wrong symbol. Force the download explicitly, then
// redraw the zones overlay once the font is available (the mute marks
// may have been drawn before it finished loading).
document.fonts.load('16px "Noto Music"', MUTE_GLYPH)
    .then(() => drawZonesOverlay())
    .catch(err => console.error('Error while loading the Noto Music font:', err));
document.fonts.ready.then(() => drawZonesOverlay());

new ResizeObserver(resizeOverlay).observe(overlay);

// Double-click toggles between fullscreen and a floating window the
// user can drag to another screen.
document.body.addEventListener('dblclick', async () => {
    try {
        const win = getCurrentWindow();
        await win.setFullscreen(!(await win.isFullscreen()));
    } catch (err) {
        console.error('Error while toggling the mirror fullscreen:', err);
    }
});

// The close-requested listener takes over the closing, whichever way it
// was triggered (OS close button of the floating mode, or the main
// window's fullscreen button calling close()): the main window must be
// told the mirror is gone (it updates its buttons), then the window is
// actually destroyed.
const win = getCurrentWindow();
win.onCloseRequested(async (event) => {
    event.preventDefault(); // closing is handled here, not by the OS
    try {
        await emit('mirror:closed');
    } catch (err) {
        console.error('Error while reporting the mirror closing:', err);
    }
    try {
        await win.destroy();
    } catch (err) {
        // The window may already be gone
        console.error('Error while destroying the mirror window:', err);
    }
});

// The cursor lead is the app-wide config (shared with the main window): read
// it at startup and follow the live reload. The clock calibration is the
// mirror's own (a distinct `performance.now()` origin).
invoke('get_config')
    .then(config => cursorLead.setLeadMs(config.cursor_lead_ms))
    .catch(err => console.error('Error in get_config (mirror):', err));
listen('config-reloaded', (event) => cursorLead.setLeadMs(event.payload.cursor_lead_ms));
cursorLead.clock.start();

// Announce readiness: the main window answers with the current image
// and zone snapshots.
emit('mirror:ready');
