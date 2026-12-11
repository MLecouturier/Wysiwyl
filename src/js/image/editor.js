// Image editor: the image-processing pipeline (grid re-render, labels,
// preview routing), the shape tools (rotate, crop, perspective transform)
// and their controls. Owns the crop/transform state; the pixelOverlay
// mouse listeners stay in main.js (shared with the zone tools) and drive
// the exported cropState/crop helpers. The projection mirror is reached
// through hooks and the event bus.

import { t, translateError } from '../core/i18n.js';
import { viewer } from '../core/state.js';
import { appEvents } from '../core/state.js';
import {
    SLIDER_STEPS, MIN_CELLS, sliderToCells, cellsToSlider,
    sliderToPosterizeLevels, posterizeLevelsToSlider, sliderToDitherLevels,
    complementInRange, parseGridWidthInput,
} from '../core/utils.js';
import { decodePixelResponse } from '../core/utils.js';
import { computeZoomedLayout } from '../core/geometry.js';
import { synthHighlights } from '../core/state.js';
import { clearOverlay, redrawAllHighlights, getImageLayout } from '../synth/selection.js';
import { sendSynthZones, sendSynthMuteZones } from '../synth/selection.js';
import { updateZonesLabel } from '../synth/model.js';
import { updateAllSynthZones } from '../synth/cards.js';
import { cancelZonePicking } from '../synth/selection.js';
import { resetHistory } from '../synth/history.js';
import { registerShortcut, registerEscape, SCOPE } from '../core/shortcuts.js';
import { enterConsumed } from '../core/focus.js';
import { resetZoom, syncViewerSurfaces } from './zoom.js';
import { getLfoOffset, configureLfo, resetLfos } from './lfo.js';

// Deferred so importing this module does not touch the Tauri globals.
const invoke = (...args) => window.__TAURI__.core.invoke(...args);

// Cross-domain hooks injected by main.js at startup.
let hooks = { isMirrorOpen: () => false };
export function configureImageEditor(injected) {
    hooks = { ...hooks, ...injected };
}

const resetBtn = document.querySelector('#reset-btn');
const rotateBtn = document.querySelector('#rotate-img-btn');
const cropBtn = document.querySelector('#crop-img-btn');
const transformBtn = document.querySelector('#transform-img-btn');
const showOriginalBtn = document.querySelector('#show-original-btn');
const preview = document.querySelector('#preview');
const previewCanvas = document.querySelector('#processed-preview');
const viewerEmpty = document.querySelector('#viewer-empty');
const pixelOverlay = document.querySelector('#pixel-overlay');
const gridSlider = document.querySelector('#grid-width');
const gridValue = document.querySelector('#grid-width-value');
const vibrance = document.querySelector('#vibrance');
const vibranceValue = document.querySelector('#vibrance-value');
const contrast = document.querySelector('#contrast');
const contrastValue = document.querySelector('#contrast-value');
const brightness = document.querySelector('#brightness');
const brightnessValue = document.querySelector('#brightness-value');
const posterize = document.querySelector('#posterize');
const posterizeValue = document.querySelector('#posterize-value');
const texture = document.querySelector('#texture');
const textureValue = document.querySelector('#texture-value');
const clarity = document.querySelector('#clarity');
const clarityValue = document.querySelector('#clarity-value');
const simplify = document.querySelector('#simplify');
const simplifyValue = document.querySelector('#simplify-value');
const autoLevelsBtn = document.querySelector('#auto-levels-btn');
const dimensionsInfo = document.querySelector('#dimensions-info');
const ditherBtn = document.querySelector('#dither-btn');
const controls = document.querySelector('#controls');
const simplifyLabel = simplify.closest('label');
const posterizeLabel = posterize.closest('label');
const simplifyHead = simplifyLabel.querySelector('.control-head > span');
const posterizeHead = posterizeLabel.querySelector('.control-head > span');
const DEFAULT_DITHER_LEVELS = 8;
const DEFAULT_DITHER_STRENGTH = 100;

// Crop state, exported so main.js's shared pixelOverlay listeners can
// drive it without a large accessor surface.
export const cropState = { mode: false, rect: null, drag: null, ratio: null };

function currentGridWidth() {
  return sliderToCells(Number(gridSlider.value), viewer.origWidth);
}

// ---------- Settings ----------
// Applies the live LFO offset to a slider value, clamped to its range. The
// slider itself stays the center of the oscillation (its displayed value is
// unchanged); only the value handed to the backend is modulated.
function modulatedValue(el, targetId) {
  const offset = getLfoOffset(targetId);
  const base = Number(el.value);
  if (!offset) return base;
  const min = Number(el.min);
  const max = Number(el.max);
  return Math.min(max, Math.max(min, base + offset));
}

// Same as modulatedValue, rounded to the slider step: the backend's integer
// fields (brightness → image::brighten) reject the LFOs' fractional offsets.
function modulatedInt(el, targetId) {
  return Math.round(modulatedValue(el, targetId));
}

function isDitherActive() {
  return ditherBtn.classList.contains('active');
}

function buildParams() {
  const dither = isDitherActive();
  const posterizeSlider = modulatedValue(posterize, 'posterize');
  const simplifySlider = modulatedValue(simplify, 'simplify');
  return {
    grid_width:       currentGridWidth(),
    grid_height:      null,              // always deduced from the ratio
    contrast:         modulatedValue(contrast, 'contrast'),
    brightness:       modulatedInt(brightness, 'brightness'),
    vibrance:         modulatedValue(vibrance, 'vibrance'),
    // While dithering, the posterize and simplify sliders drive the dither
    // stage instead: the plain stages are bypassed so nothing double-applies.
    posterize_levels: dither ? null : sliderToPosterizeLevels(posterizeSlider),
    texture:          modulatedValue(texture, 'texture'),
    clarity:          modulatedValue(clarity, 'clarity'),
    simplify:         dither ? 0 : simplifySlider,
    auto_levels:      autoLevelsBtn.classList.contains('active'),
    dither,
    dither_levels:     sliderToDitherLevels(posterizeSlider),
    dither_strength:   simplifySlider,
  };
}

// The two shared sliders change meaning while dithering: Simplification
// becomes the error Diffusion, Posterization becomes the Niveaux. Their
// label text, tooltip keys and readouts follow, and the `dither-mode` class
// lets other modules (the LFO readout, image/lfo.js) show the matching value
// scale. The class is a JS hook only: it carries no styling of its own.
function syncDitherModeLabels() {
  const on = isDitherActive();
  controls.classList.toggle('dither-mode', on);

  const setLabel = (label, head, key) => {
    label.dataset.i18nTitle = key;
    label.title = t(key);
    head.dataset.i18n = key;
    head.textContent = t(key);
  };

  if (on) {
    setLabel(simplifyLabel, simplifyHead, 'controls.ditherStrength');
    setLabel(posterizeLabel, posterizeHead, 'controls.ditherLevels');
  } else {
    setLabel(simplifyLabel, simplifyHead, 'controls.simplify');
    setLabel(posterizeLabel, posterizeHead, 'controls.posterize');
  }
}

// The two shared sliders are mirrored when the dither toggle flips:
// Simplification ↔ Diffusion (0–100) and Posterize ↔ Levels (slider
// positions). Both mappings are involutions, so toggling twice restores
// the previous state. `complementInRange` keeps the slider ranges in one
// place (0–100 for simplify, 0–SLIDER_STEPS for posterize).
function invertSharedSliders(on) {
  simplify.value = complementInRange(
    Number(simplify.value), Number(simplify.min), Number(simplify.max));
  if (on && Number(posterize.value) === 0) {
    // Special case: entering dither from Posterize "off" seeds a visible
    // level count (8) rather than the mirror's 2-level end of the scale.
    posterize.value = posterizeLevelsToSlider(DEFAULT_DITHER_LEVELS);
  } else {
    posterize.value = complementInRange(
      Number(posterize.value), Number(posterize.min), Number(posterize.max));
  }
}

// ---------- Display ----------
function paintPreviewCanvas(pixels) {
    if (previewCanvas.width !== pixels.width) previewCanvas.width = pixels.width;
    if (previewCanvas.height !== pixels.height) previewCanvas.height = pixels.height;
    previewCanvas.getContext('2d').putImageData(
        new ImageData(pixels.rgba, pixels.width, pixels.height), 0, 0);
}

// Shows the right surface: the <img> for the original ("Show original"
// toggle), the canvas for everything that comes as raw pixels (processed
// image, transform live preview — the latter taking precedence).
// The original is routed by the toggle: in the main viewer while the
// projection mirror is closed. While the mirror is open, both surfaces
// are stacked there permanently (the toggle swaps their order instead,
// see mirror/window.js), and the main viewer falls back to the grid
// render and stays interactive.
export function updatePreviewSrc() {
    const showOrig = showOriginalBtn.classList.contains('active') && !hooks.isMirrorOpen();
    const pixels = viewer.transformPreviewPixels ?? (showOrig ? null : viewer.processedPixels);

    if (pixels) {
        paintPreviewCanvas(pixels);
        previewCanvas.classList.remove('hidden');
        preview.classList.add('hidden');
    } else if (showOrig && viewer.originalPng) {
        preview.src = `data:image/png;base64,${viewer.originalPng}`;
        preview.classList.remove('hidden');
        previewCanvas.classList.add('hidden');
    } else {
        preview.classList.add('hidden');
        previewCanvas.classList.add('hidden');
    }

    // The processed view is the grid render: show cells as crisp blocks
    previewCanvas.classList.toggle('pixelated', !showOrig && viewer.transformPreviewPixels === null);

    // The surfaces are positioned explicitly (the zoom can exceed the
    // viewer): size them to the zoom-aware layout of the shown pixels.
    syncViewerSurfaces();

    appEvents.emit('viewer-image-changed');
}

export function syncLabels() {
  gridValue.textContent       = viewer.hasImage ? currentGridWidth() : '-';
  contrastValue.textContent   = Number(contrast.value).toFixed(0);
  brightnessValue.textContent = Number(brightness.value).toFixed(0);
  vibranceValue.textContent   = Number(vibrance.value).toFixed(0);
  textureValue.textContent    = Number(texture.value).toFixed(0);
  clarityValue.textContent    = Number(clarity.value).toFixed(0);
  simplifyValue.textContent   = Number(simplify.value).toFixed(0);
  syncDitherModeLabels();

  if (isDitherActive()) {
    const levels = sliderToDitherLevels(Number(posterize.value));
    posterizeValue.textContent = t('controls.posterizeLevels', { count: levels });
  } else {
    const p = sliderToPosterizeLevels(Number(posterize.value));
    posterizeValue.textContent = p ? t('controls.posterizeLevels', { count: p }) : t('controls.posterizeOff');
  }
}

// ---------- Refresh ----------
let pending = false;
let rerun = false; // a refresh was requested while one was in flight
let rerunLight = false; // the replay keeps the lightest mode requested
let lastDimensionsInfo = null; // remembers the last result, to retranslate on locale change
// Parameters of the last render actually installed, and a counter of the
// original image replacements. An LFO modulating a cheap adjustment asks for a
// render ~30 times a second, most often with the same quantized value: the
// backend is a pure function of (original, params), so an identical request
// needs no IPC and no repaint at all. Any path that replaces the original bumps
// the epoch, which always forces the next render.
let lastRenderKey = null;
let renderEpoch = 0;

// Forgets the last rendered parameters: the original image is about to be
// replaced (new document, rotate/crop/transform, session load), so an identical
// parameter set must not be mistaken for an unchanged image.
export function invalidateRender() {
  lastRenderKey = null;
  renderEpoch += 1;
}

// Renders the processed grid. The backend runs the render off the main
// thread, so requests can overlap: one requested while another is in
// flight is not dropped but replayed once the first completes (with the
// then-current settings) — a reshape's refresh must never be lost behind
// a slider's.
//
// `light` skips everything that only matters when the grid itself changed
// (overlay clearing, zone re-push, history baseline, dimensions line): the
// LFO animation calls it at ~30 fps and must not disturb the selection
// tools or repaint the highlights every frame.
export async function refresh(light = false) {
  if (!viewer.hasImage) return;
  const params = buildParams();
  const epoch = renderEpoch;
  const key = JSON.stringify(params);
  // Nothing changed since the last installed render: no IPC, no repaint.
  if (!pending && key === lastRenderKey) return;
  if (pending) {
    rerun = true;
    // The replay keeps the lightest mode only if *every* concurrent
    // request was light: a full refresh must never be downgraded.
    rerunLight = rerunLight && light;
    return;
  }
  pending = true;
  rerun = false;
  rerunLight = true;

  try {
    const prevW = viewer.gridW;
    const prevH = viewer.gridH;
    const buf = await invoke('apply_image_adjustments', { params });
    const decoded = decodePixelResponse(buf);

    viewer.processedPixels = decoded;
    // Adopt the new grid before repainting: the repaint emits
    // viewer-image-changed, whose mirror push reads gridW/gridH from this
    // state to detect a reshape — reading them afterwards would pair the new
    // pixels with the previous dimensions.
    viewer.totalPixels = decoded.width * decoded.height;
    viewer.gridW = decoded.width;
    viewer.gridH = decoded.height;
    // Remember what this render was made of (only if the original did not
    // change meanwhile: the epoch then differs and the key is dropped).
    lastRenderKey = epoch === renderEpoch ? key : null;

    updatePreviewSrc();

    if (!light) {
      clearOverlay();
      cancelZonePicking();
      updateAllSynthZones();

      // A grid change clips the zones: that is out of the undo scope, so it
      // starts a fresh history baseline (and drops the pending captures).
      if (decoded.width !== prevW || decoded.height !== prevH) resetHistory();

      lastDimensionsInfo = {
        origWidth: viewer.origWidth, origHeight: viewer.origHeight,
        width: decoded.width, height: decoded.height,
        cellCount: viewer.totalPixels,
      };
      dimensionsInfo.textContent = t('controls.dimensionsInfo', lastDimensionsInfo);
    }
  } catch (err) {
    // The original changed under this render (a reshape raced it): the
    // replayed refresh below renders the new one
    if (err?.code === 'image_changed') {
      rerun = true;
    } else {
      console.error('Error while processing:', err);
      dimensionsInfo.textContent = translateError(err);
    }
  } finally {
    pending = false;
  }
  if (rerun) await refresh(rerunLight);
}

let debounceId = null;
function scheduleRefresh(delay = 60) {
  clearTimeout(debounceId);
  debounceId = setTimeout(refresh, delay);
}

// ---------- Opening an image (new document) ----------
// The file picker and the dirty-session prompt live in main.js (one merged
// "Open" action for images and sessions); the backend has already replaced
// the original image with the picked one when this runs.
export async function startDocumentFromImage(result) {
    exitCropMode();
    closeTransformPanel();

    viewer.origWidth   = result.orig_width;
    viewer.origHeight  = result.orig_height;
    viewer.originalPng = result.base64_png;
    viewer.hasImage    = true;

    // A new document starts from the default processing settings: the
    // previous session's image and synths are gone (see main.js).
    resetImageAdjustments();
    showOriginalBtn.classList.remove('active');

    viewerEmpty.classList.add('hidden');

    syncLabels();
    // The original was just replaced on the backend too: an identical
    // parameter set must not be mistaken for an unchanged image.
    invalidateRender();
    await refresh();
    resetHistory(); // a new image is a fresh undo baseline
    resetZoom();    // a new image starts fit to the viewer
}

// ---------- Image shape tools (rotate / crop / transform) ----------
// Every reshape operation resets the synth zones and silences: they are
// grid coordinates and would no longer match the manipulated image.
function resetAllSynthZones() {
    synthHighlights.forEach(hi => {
        hi.zones = [];
        hi.muteZones = [];
    });
    document.querySelector('.synth-list-body').querySelectorAll('.synth-block').forEach(el => {
        const id = Number(el.dataset.synthId);
        sendSynthZones(id);
        sendSynthMuteZones(id);
        updateZonesLabel(id);
    });
    redrawAllHighlights();
}

// Applies a backend reshape result (new original) to the frontend state
async function applyReshapedImage(result) {
    appEvents.emit('session-dirty');
    viewer.origWidth   = result.orig_width;
    viewer.origHeight  = result.orig_height;
    viewer.originalPng = result.base64_png;

    resetAllSynthZones();
    syncLabels();
    updatePreviewSrc();
    // The original image was replaced: the column count and every setting
    // may be unchanged, so force the next render.
    invalidateRender();
    await refresh();
    resetHistory(); // a reshape is a fresh undo baseline
    resetZoom();    // the reshaped image starts fit to the viewer
}

// ---------- Rotation (90° steps) ----------
rotateBtn.addEventListener('click', async () => {
    if (!viewer.hasImage) return;
    try {
        const result = await invoke('rotate_image');

        exitCropMode();
        closeTransformPanel();
        await applyReshapedImage(result);
    } catch (err) {
        console.error('Error while rotating the image:', err);
        dimensionsInfo.textContent = translateError(err);
    }
});

// ---------- Crop ----------
const cropBar         = document.querySelector('#crop-bar');
export const cropApplyBtn = document.querySelector('#crop-apply-btn');
const cropCancelBtn   = document.querySelector('#crop-cancel-btn');






const CROP_HANDLE_HIT  = 6; // grab tolerance around an edge/corner, in overlay px
const CROP_HANDLE_DRAW = 8; // on-screen size of the handle squares
const CROP_MIN_SIZE    = 1; // smallest frame a resize can produce, in overlay px
export const CROP_HANDLE_CURSORS = {
    nw: 'nwse-resize', se: 'nwse-resize',
    ne: 'nesw-resize', sw: 'nesw-resize',
    n: 'ns-resize',   s: 'ns-resize',
    e: 'ew-resize',   w: 'ew-resize',
};

// Image bounds in overlay canvas pixels: the frame never leaves them
function cropImageBounds() {
    const layout = getImageLayout();
    if (layout) return { x: layout.offsetX, y: layout.offsetY, w: layout.renderW, h: layout.renderH };
    return { x: 0, y: 0, w: pixelOverlay.width, h: pixelOverlay.height };
}

// Shifts the rect (size unchanged) so it stays inside the image bounds
export function clampCropRect(rect) {
    const b = cropImageBounds();
    rect.w = Math.min(rect.w, b.w);
    rect.h = Math.min(rect.h, b.h);
    rect.x = Math.min(Math.max(rect.x, b.x), b.x + b.w - rect.w);
    rect.y = Math.min(Math.max(rect.y, b.y), b.y + b.h - rect.h);
    return rect;
}

// Re-fits an existing rect onto the forced ratio: the size is capped by both
// the current rect and the image bounds, the position keeps the rect center
export function applyCropRatioToRect(rect) {
    if (!cropState.ratio) return rect;
    const b = cropImageBounds();
    let w = rect.w;
    let h = w / cropState.ratio;
    if (h > rect.h) { h = rect.h; w = h * cropState.ratio; }
    if (w > b.w)    { w = b.w;    h = w / cropState.ratio; }
    if (h > b.h)    { h = b.h;    w = h * cropState.ratio; }
    const cx = rect.x + rect.w / 2;
    const cy = rect.y + rect.h / 2;
    return clampCropRect({ x: cx - w / 2, y: cy - h / 2, w, h });
}

// What a press at (px, py) would grab: a resize handle, the frame interior
// (move), or empty space (draw a brand new frame)
export function cropDragTargetAt(px, py) {
    if (!cropState.rect) return { kind: 'new', handle: null };
    const { x, y, w, h } = cropState.rect;
    const t = CROP_HANDLE_HIT;
    const inside = px >= x && px <= x + w && py >= y && py <= y + h;
    // A tiny frame is easier to move than to resize: interior presses move it
    if (inside && w <= 2 * t && h <= 2 * t) return { kind: 'move', handle: null };
    const nearL = Math.abs(px - x) <= t;
    const nearR = Math.abs(px - (x + w)) <= t;
    const nearT = Math.abs(py - y) <= t;
    const nearB = Math.abs(py - (y + h)) <= t;
    if (nearL && nearT) return { kind: 'resize', handle: 'nw' };
    if (nearR && nearT) return { kind: 'resize', handle: 'ne' };
    if (nearL && nearB) return { kind: 'resize', handle: 'sw' };
    if (nearR && nearB) return { kind: 'resize', handle: 'se' };
    if (nearT) return { kind: 'resize', handle: 'n' };
    if (nearB) return { kind: 'resize', handle: 's' };
    if (nearL) return { kind: 'resize', handle: 'w' };
    if (nearR) return { kind: 'resize', handle: 'e' };
    if (inside) return { kind: 'move', handle: null };
    return { kind: 'new', handle: null };
}

// Computes the frame for the drag in progress from the current pointer
// position. Every branch keeps the frame inside the image bounds.
export function updateCropDrag(cx, cy) {
    const { kind, handle, startX, startY, orig } = cropState.drag;
    const b = cropImageBounds();
    const dx = cx - startX;
    const dy = cy - startY;

    if (kind === 'move') {
        return clampCropRect({ x: orig.x + dx, y: orig.y + dy, w: orig.w, h: orig.h });
    }

    if (kind === 'new') {
        // Anchor clamped inside the image: pressing outside the image starts
        // the frame on the nearest image edge
        const ax = Math.max(b.x, Math.min(b.x + b.w, startX));
        const ay = Math.max(b.y, Math.min(b.y + b.h, startY));
        const dirX = cx >= ax ? 1 : -1;
        const dirY = cy >= ay ? 1 : -1;
        const availW = dirX > 0 ? b.x + b.w - ax : ax - b.x;
        const availH = dirY > 0 ? b.y + b.h - ay : ay - b.y;
        let w = Math.min(Math.abs(cx - ax), availW);
        let h = Math.min(Math.abs(cy - ay), availH);
        if (cropState.ratio) {
            // Dominant drag axis drives the frame, the other follows
            if (w >= h * cropState.ratio) {
                h = w / cropState.ratio;
                if (h > availH) { h = availH; w = h * cropState.ratio; }
            } else {
                w = h * cropState.ratio;
                if (w > availW) { w = availW; h = w / cropState.ratio; }
            }
        }
        return { x: dirX > 0 ? ax : ax - w, y: dirY > 0 ? ay : ay - h, w, h };
    }

    // --- resize ---
    if (!cropState.ratio) {
        let left = orig.x, right = orig.x + orig.w;
        let top = orig.y, bottom = orig.y + orig.h;
        if (handle.includes('w')) left = orig.x + dx;
        if (handle.includes('e')) right = orig.x + orig.w + dx;
        if (handle.includes('n')) top = orig.y + dy;
        if (handle.includes('s')) bottom = orig.y + orig.h + dy;
        left  = Math.min(Math.max(left, b.x), right - CROP_MIN_SIZE);
        right = Math.min(Math.max(right, left + CROP_MIN_SIZE), b.x + b.w);
        top   = Math.min(Math.max(top, b.y), bottom - CROP_MIN_SIZE);
        bottom = Math.min(Math.max(bottom, top + CROP_MIN_SIZE), b.y + b.h);
        return { x: left, y: top, w: right - left, h: bottom - top };
    }

    // Ratio-locked resize: the opposite edge/corner stays anchored. Corner
    // handles follow the dominant drag axis; edge handles resize along their
    // axis and stay centered on the other.
    const horiz = handle.includes('w') || handle.includes('e');
    const vert  = handle.includes('n') || handle.includes('s');
    if (horiz && vert) {
        const ax = handle.includes('w') ? orig.x + orig.w : orig.x; // anchored vertical edge
        const ay = handle.includes('n') ? orig.y + orig.h : orig.y; // anchored horizontal edge
        const availW = handle.includes('w') ? ax - b.x : b.x + b.w - ax;
        const availH = handle.includes('n') ? ay - b.y : b.y + b.h - ay;
        const wantW = handle.includes('w') ? orig.w - dx : orig.w + dx;
        const wantH = handle.includes('n') ? orig.h - dy : orig.h + dy;
        let w, h;
        if (wantW >= wantH * cropState.ratio) { w = wantW; h = w / cropState.ratio; }
        else                            { h = wantH; w = h * cropState.ratio; }
        w = Math.max(CROP_MIN_SIZE, Math.min(w, availW));
        h = w / cropState.ratio;
        if (h > availH) { h = availH; w = h * cropState.ratio; }
        return clampCropRect({
            x: handle.includes('w') ? ax - w : ax,
            y: handle.includes('n') ? ay - h : ay,
            w, h,
        });
    }
    const centerX = orig.x + orig.w / 2;
    const centerY = orig.y + orig.h / 2;
    let w, h;
    if (horiz) {
        const availW = Math.min(centerX - b.x, b.x + b.w - centerX) * 2;
        const wantW = handle === 'w' ? orig.w - dx : orig.w + dx;
        w = Math.max(CROP_MIN_SIZE, Math.min(wantW, availW));
        h = w / cropState.ratio;
        const availH = Math.min(centerY - b.y, b.y + b.h - centerY) * 2;
        if (h > availH) { h = availH; w = h * cropState.ratio; }
    } else {
        const availH = Math.min(centerY - b.y, b.y + b.h - centerY) * 2;
        const wantH = handle === 'n' ? orig.h - dy : orig.h + dy;
        h = Math.max(CROP_MIN_SIZE, Math.min(wantH, availH));
        w = h * cropState.ratio;
        const availW = Math.min(centerX - b.x, b.x + b.w - centerX) * 2;
        if (w > availW) { w = availW; h = w / cropState.ratio; }
    }
    return clampCropRect({ x: centerX - w / 2, y: centerY - h / 2, w, h });
}

export function drawCropOverlay() {
    const ctx = pixelOverlay.getContext('2d');
    ctx.clearRect(0, 0, pixelOverlay.width, pixelOverlay.height);
    if (!cropState.rect) return;
    const { x, y, w, h } = cropState.rect;
    const vw = pixelOverlay.width;
    const vh = pixelOverlay.height;

    ctx.save();
    // Dim everything outside the selection
    ctx.fillStyle = 'rgba(0, 0, 0, 0.55)';
    ctx.fillRect(0, 0, vw, y);
    ctx.fillRect(0, y + h, vw, vh - y - h);
    ctx.fillRect(0, y, x, h);
    ctx.fillRect(x + w, y, vw - x - w, h);
    // Selection outline
    ctx.strokeStyle = '#ffffff';
    ctx.lineWidth = 1.5;
    ctx.setLineDash([6, 4]);
    ctx.strokeRect(x, y, w, h);
    // Corner & edge handles
    ctx.setLineDash([]);
    ctx.fillStyle = '#ffffff';
    const hs = CROP_HANDLE_DRAW;
    for (const [hx, hy] of [
        [x, y], [x + w / 2, y], [x + w, y],
        [x + w, y + h / 2], [x + w, y + h], [x + w / 2, y + h],
        [x, y + h], [x, y + h / 2],
    ]) {
        ctx.fillRect(hx - hs / 2, hy - hs / 2, hs, hs);
    }
    ctx.restore();
}

function enterCropMode() {
    if (!viewer.hasImage || cropState.mode) return;
    cancelZonePicking();
    closeTransformPanel();
    resetZoom(); // crop works on the fit view, not on a magnified one
    cropState.mode = true;
    cropState.rect = null;
    cropState.drag = null;
    // Each session starts free-form: predictable behavior across sessions
    cropState.ratio = null;
    cropRatioGroup.querySelectorAll('.ratio-btn').forEach(btn => {
        btn.classList.toggle('active', !btn.dataset.cropRatio);
    });
    cropBtn.classList.add('active');
    pixelOverlay.classList.add('picking');
    pixelOverlay.style.cursor = 'crosshair';
    cropBar.classList.remove('hidden');
    cropApplyBtn.disabled = true;
    drawCropOverlay();
}

export function exitCropMode() {
    if (!cropState.mode) return;
    cropState.mode = false;
    cropState.rect = null;
    cropState.drag = null;
    cropBtn.classList.remove('active');
    pixelOverlay.classList.remove('picking');
    pixelOverlay.style.cursor = '';
    cropBar.classList.add('hidden');
    redrawAllHighlights();
}

cropBtn.addEventListener('click', () => cropState.mode ? exitCropMode() : enterCropMode());
cropCancelBtn.addEventListener('click', exitCropMode);

// ---------- Crop: forced aspect ratio ----------
const cropRatioGroup = document.querySelector('#crop-ratio-group');

// "1", "4/3", "16/9"... -> number (w/h); "" -> null (free form)
function parseCropRatio(str) {
    if (!str) return null;
    const m = str.match(/^(\d+(?:\.\d+)?)(?:\s*\/\s*(\d+(?:\.\d+)?))?$/);
    if (!m) return null;
    return m[2] ? Number(m[1]) / Number(m[2]) : Number(m[1]);
}

cropRatioGroup.addEventListener('click', (e) => {
    const btn = e.target.closest('.ratio-btn');
    if (!btn) return;
    const ratio = parseCropRatio(btn.dataset.cropRatio);
    if (ratio === cropState.ratio) return;
    cropState.ratio = ratio;
    cropRatioGroup.querySelectorAll('.ratio-btn').forEach(b => b.classList.toggle('active', b === btn));
    // An existing frame is re-fitted onto the new ratio
    if (cropState.rect) {
        cropState.rect = applyCropRatioToRect(cropState.rect);
        drawCropOverlay();
    }
});

cropApplyBtn.addEventListener('click', async () => {
    if (!cropState.mode || !cropState.rect || !viewer.hasImage) return;
    const layout = getImageLayout();
    if (!layout) return;

    // Overlay canvas pixels → original image pixels
    const x = Math.max(0, Math.round((cropState.rect.x - layout.offsetX) / layout.renderW * viewer.origWidth));
    const y = Math.max(0, Math.round((cropState.rect.y - layout.offsetY) / layout.renderH * viewer.origHeight));
    const w = Math.max(1, Math.min(viewer.origWidth - x, Math.round(cropState.rect.w / layout.renderW * viewer.origWidth)));
    const h = Math.max(1, Math.min(viewer.origHeight - y, Math.round(cropState.rect.h / layout.renderH * viewer.origHeight)));

    try {
        const result = await invoke('crop_image', { x, y, width: w, height: h });
        exitCropMode();
        await applyReshapedImage(result);
    } catch (err) {
        console.error('Error while cropping the image:', err);
        dimensionsInfo.textContent = translateError(err);
    }
});

// ---------- Transform (fine rotation + perspective) ----------
const transformPanel         = document.querySelector('#transform-panel');
export const transformApplyBtn = document.querySelector('#transform-apply-btn');
const transformCancelBtn     = document.querySelector('#transform-cancel-btn');
const transformRotation      = document.querySelector('#transform-rotation');
const transformRotationValue = document.querySelector('#transform-rotation-value');
const transformPerspV        = document.querySelector('#transform-persp-v');
const transformPerspVValue   = document.querySelector('#transform-persp-v-value');
const transformPerspH        = document.querySelector('#transform-persp-h');
const transformPerspHValue   = document.querySelector('#transform-persp-h-value');
const transformGridBtn       = document.querySelector('#transform-grid-btn');

let transformActive = false;
let transformDebounceId = null;
let transformRequestToken = 0;     // discards stale preview responses

function transformParams() {
    return {
        rotation: Number(transformRotation.value),
        perspective_v: Number(transformPerspV.value) / 100,
        perspective_h: Number(transformPerspH.value) / 100,
    };
}

function isTransformPending() {
    const p = transformParams();
    return p.rotation !== 0 || p.perspective_v !== 0 || p.perspective_h !== 0;
}

// ---------- Alignment grid overlay ----------
// Computes the render rect of the image currently displayed in the viewer:
// the transform preview while the panel is open (its canvas changes size
// with the rotation/perspective), the processed grid otherwise. Follows
// the viewer zoom like the rest of the overlays.
function getDisplayedImageLayout() {
    const vw = pixelOverlay.width;
    const vh = pixelOverlay.height;
    const pixels = viewer.transformPreviewPixels ?? viewer.processedPixels;
    if (!pixels || !pixels.width || !pixels.height || !vw || !vh) return null;
    return computeZoomedLayout(
        vw, vh, pixels.width, pixels.height,
        viewer.zoom, viewer.zoomCenterX, viewer.zoomCenterY,
    );
}

// Rule of thirds plus a finer 12-division grid, drawn over the displayed
// image. The grid is fixed relative to the viewer: it does not rotate with
// the image, so it can be used as an alignment reference.
const TRANSFORM_GRID_DIVISIONS = 12;

function drawTransformGrid() {
    const layout = getDisplayedImageLayout();
    if (!layout) return;
    const { offsetX, offsetY, renderW, renderH } = layout;
    const ctx = pixelOverlay.getContext('2d');

    ctx.save();
    ctx.lineWidth = 1;

    const vline = i => offsetX + Math.round(renderW * i / TRANSFORM_GRID_DIVISIONS) + 0.5;
    const hline = i => offsetY + Math.round(renderH * i / TRANSFORM_GRID_DIVISIONS) + 0.5;
    const third1 = TRANSFORM_GRID_DIVISIONS / 3;
    const third2 = 2 * TRANSFORM_GRID_DIVISIONS / 3;

    // Fine grid (thirds drawn separately, stronger)
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.2)';
    ctx.beginPath();
    for (let i = 1; i < TRANSFORM_GRID_DIVISIONS; i++) {
        if (i === third1 || i === third2) continue;
        ctx.moveTo(vline(i), offsetY);
        ctx.lineTo(vline(i), offsetY + renderH);
        ctx.moveTo(offsetX, hline(i));
        ctx.lineTo(offsetX + renderW, hline(i));
    }
    ctx.stroke();

    // Rule of thirds
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.5)';
    ctx.beginPath();
    for (const i of [third1, third2]) {
        ctx.moveTo(vline(i), offsetY);
        ctx.lineTo(vline(i), offsetY + renderH);
        ctx.moveTo(offsetX, hline(i));
        ctx.lineTo(offsetX + renderW, hline(i));
    }
    ctx.stroke();

    // Displayed image bounds (the transform preview includes transparent
    // corners when rotated)
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.35)';
    ctx.strokeRect(offsetX + 0.5, offsetY + 0.5, renderW - 1, renderH - 1);

    ctx.restore();
}

// Rebuilds the whole overlay while the transform panel is open: synth
// highlights first, alignment grid on top.
export function redrawTransformOverlay() {
    redrawAllHighlights();
    if (transformGridBtn.classList.contains('active')) drawTransformGrid();
}

function syncTransformLabels() {
    transformRotationValue.textContent = `${Number(transformRotation.value).toFixed(1)}°`;
    transformPerspVValue.textContent = Number(transformPerspV.value);
    transformPerspHValue.textContent = Number(transformPerspH.value);
    transformApplyBtn.disabled = !isTransformPending();
}

function scheduleTransformPreview(delay = 150) {
    clearTimeout(transformDebounceId);
    transformDebounceId = setTimeout(requestTransformPreview, delay);
}

async function requestTransformPreview() {
    if (!transformActive) return;
    // No adjustment: show the original as-is (no backend round trip)
    if (!isTransformPending()) {
        transformRequestToken++;
        viewer.transformPreviewPixels = null;
        updatePreviewSrc();
        redrawTransformOverlay();
        return;
    }
    const params = transformParams();
    const token = ++transformRequestToken;
    try {
        const buf = await invoke('preview_image_transform', { params });
        if (!transformActive || token !== transformRequestToken) return;
        viewer.transformPreviewPixels = decodePixelResponse(buf);
        updatePreviewSrc();
        redrawTransformOverlay();
    } catch (err) {
        console.error('Error in preview_image_transform:', err);
    }
}

function openTransformPanel() {
    if (!viewer.hasImage || transformActive) return;
    cancelZonePicking();
    exitCropMode();
    resetZoom(); // the transform preview is evaluated on the fit view
    transformActive = true;
    transformBtn.classList.add('active');
    transformPanel.classList.remove('hidden');
    // The sliders start from zero: any previous adjustment was consumed
    // into the original when applied
    transformRotation.value = 0;
    transformPerspV.value = 0;
    transformPerspH.value = 0;
    syncTransformLabels();
    viewer.transformPreviewPixels = null;
    updatePreviewSrc();
    redrawTransformOverlay();
}

export function closeTransformPanel() {
    if (!transformActive) return;
    transformActive = false;
    clearTimeout(transformDebounceId);
    transformRequestToken++;
    viewer.transformPreviewPixels = null;
    transformBtn.classList.remove('active');
    transformPanel.classList.add('hidden');
    updatePreviewSrc();
    redrawAllHighlights(); // removes the alignment grid
}

transformBtn.addEventListener('click', () => transformActive ? closeTransformPanel() : openTransformPanel());
transformCancelBtn.addEventListener('click', closeTransformPanel);

[transformRotation, transformPerspV, transformPerspH].forEach(el => {
    el.addEventListener('input', () => {
        syncTransformLabels();
        scheduleTransformPreview();
    });
});

transformGridBtn.addEventListener('click', () => {
    transformGridBtn.classList.toggle('active');
    redrawTransformOverlay();
});

// Keyboard control while the transform panel is open: arrows adjust the
// perspective, Shift+up/down the fine rotation. Registered as global-scope
// bindings that stand down when the focus is already in a form field or
// button (the focused widget handles the keys itself). Auto-repeat is
// allowed so holding an arrow keeps adjusting.
function adjustTransformSlider(slider, delta) {
    const next = Math.min(Number(slider.max), Math.max(Number(slider.min), Number(slider.value) + delta));
    // Rounded to one decimal: the rotation accumulates 0.1 steps and the
    // float sum would drift (0.1 + 0.2 = 0.30000000000000004)
    slider.value = Math.round(next * 10) / 10;
    syncTransformLabels();
    scheduleTransformPreview();
}

const transformKeysApply = () => transformActive && !enterConsumed(document.activeElement);

registerShortcut({
    id: 'transform-rotation', key: /^Arrow(Up|Down)$/, shift: true, primary: false, alt: false,
    scope: SCOPE.GLOBAL, repeat: true, when: transformKeysApply,
    run: e => adjustTransformSlider(transformRotation, e.key === 'ArrowUp' ? 0.1 : -0.1),
});

registerShortcut({
    id: 'transform-perspective', key: /^Arrow(Up|Down|Left|Right)$/, shift: false, primary: false, alt: false,
    scope: SCOPE.GLOBAL, repeat: true, when: transformKeysApply,
    run: e => {
        if (e.key === 'ArrowUp') adjustTransformSlider(transformPerspV, 1);
        else if (e.key === 'ArrowDown') adjustTransformSlider(transformPerspV, -1);
        else if (e.key === 'ArrowLeft') adjustTransformSlider(transformPerspH, -1);
        else adjustTransformSlider(transformPerspH, 1);
    },
});

// Escape targets: the crop frame and the transform panel, each ownable by
// this module. Priority 40 sits above zone picking (30) and help (10).
registerEscape(40, () => cropState.mode, () => exitCropMode());
registerEscape(40, () => transformActive, () => closeTransformPanel());

// Double-click on a slider resets it to zero
[transformRotation, transformPerspV, transformPerspH].forEach(el => {
    el.addEventListener('dblclick', () => {
        el.value = 0;
        syncTransformLabels();
        scheduleTransformPreview();
    });
});

transformApplyBtn.addEventListener('click', async () => {
    if (!transformActive || !viewer.hasImage || !isTransformPending()) return;
    const params = transformParams();
    try {
        const result = await invoke('apply_image_transform', { params });
        closeTransformPanel(); // restores the normal preview
        await applyReshapedImage(result);
    } catch (err) {
        console.error('Error while transforming the image:', err);
        dimensionsInfo.textContent = translateError(err);
    }
});

// ---------- Dithering (Floyd-Steinberg) ----------
// The toggle arms the finishing quantization step. While active, the shared
// Simplification and Posterization sliders become its Diffusion and Niveaux
// (see buildParams and syncDitherModeLabels): no separate options panel.
// Flipping the mode mirrors both sliders so the two modes stay linked.
ditherBtn.addEventListener('click', () => {
  if (!viewer.hasImage) return;
  const on = !isDitherActive();
  invertSharedSliders(on);
  ditherBtn.classList.toggle('active', on);
  appEvents.emit('session-dirty');
  syncLabels();
  scheduleRefresh();
});

// ---------- Reset ----------
// Puts every image adjustment (and the LFOs) back to its default value.
// Shared with the "new document" path (main.js/startDocumentFromImage) so
// opening an image starts from the same defaults as the Reset button.
function resetImageAdjustments() {
  gridSlider.value  = SLIDER_STEPS;
  contrast.value    = 0;
  brightness.value  = 0;
  vibrance.value  = 0;
  posterize.value   = 0;
  texture.value    = 0;
  clarity.value    = 0;
  simplify.value   = 0;
  autoLevelsBtn.classList.remove('active');
  ditherBtn.classList.remove('active');
  resetLfos(); // LFOs off, every assignment dropped
}

resetBtn.addEventListener('click', () => {
  resetImageAdjustments();

  appEvents.emit('session-dirty');
  syncLabels();
  refresh();
});
// ---------- Listeners ----------
// The column-count change only ever happens while nothing plays (the
// slider is locked during playback): the debounced refresh re-renders
// continuously during the drag, and the zones simply stay at their
// place — updateAllSynthZones clips them to the new grid and drops
// the ones that no longer intersect it.
[gridSlider, contrast, brightness, vibrance, posterize, texture, clarity, simplify].forEach(el => {
  el.addEventListener('input', () => {
    syncLabels();
    scheduleRefresh();
  });
});

// Double-click a slider to reset it to its default value (0 for the
// adjustments, the maximum for the grid width)
const sliderDefaults = new Map([
  [gridSlider, SLIDER_STEPS],
  [contrast, 0],
  [brightness, 0],
  [vibrance, 0],
  [posterize, 0],
  [texture, 0],
  [clarity, 0],
  [simplify, 0],
]);
// The shared sliders reset to their dither defaults while dithering.
function sliderDefault(el) {
  if (isDitherActive() && el === simplify) return DEFAULT_DITHER_STRENGTH;
  if (isDitherActive() && el === posterize) return posterizeLevelsToSlider(DEFAULT_DITHER_LEVELS);
  return sliderDefaults.get(el);
}
sliderDefaults.forEach((def, el) => {
  el.addEventListener('dblclick', () => {
    const target = sliderDefault(el) ?? def;
    if (Number(el.value) === Number(target)) return;
    el.value = target;
    appEvents.emit('session-dirty');
    syncLabels();
    scheduleRefresh();
  });
});

autoLevelsBtn.addEventListener('click', () => {
  autoLevelsBtn.classList.toggle('active');
  appEvents.emit('session-dirty');
  scheduleRefresh();
});

// ---------- Manual column entry: double-click the placeholder ----------
// The column count normally follows the logarithmic slider; a
// double-click on the displayed count opens an inline input to type an
// exact number instead. Values outside 2..origWidth are refused (the
// input closes without changing anything), as is any entry while the
// controls are locked during playback.
gridValue.addEventListener('dblclick', () => {
  if (!viewer.hasImage || gridSlider.disabled || document.querySelector('#grid-width-input')) return;

  const input = document.createElement('input');
  input.type = 'number';
  input.id = 'grid-width-input';
  input.className = 'grid-width-input';
  input.min = MIN_CELLS;
  input.max = viewer.origWidth;
  input.step = 1;
  input.value = currentGridWidth();

  gridValue.classList.add('hidden');
  gridValue.after(input);
  input.focus();
  input.select();

  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    input.remove();
    gridValue.classList.remove('hidden');
  };
  const commit = () => {
    if (closed) return;
    // The controls may have been locked while the field was open (a synth
    // started from a shortcut): resizing the grid mid-playback would move
    // the zones and the playheads in flight, so the entry is dropped.
    if (gridSlider.disabled) { close(); return; }
    const cells = parseGridWidthInput(input.value, viewer.origWidth);
    if (cells !== null) {
      gridSlider.value = cellsToSlider(cells, viewer.origWidth);
      appEvents.emit('session-dirty');
      syncLabels();
      scheduleRefresh();
    }
    close();
  };

  input.addEventListener('keydown', (e) => {
    // Enter commits, Escape cancels; stopPropagation prevents global
    // handlers (zone picking, help mode) from firing as well
    e.stopPropagation();
    if (e.key === 'Enter') commit();
    else if (e.key === 'Escape') close();
  });
  input.addEventListener('blur', commit);
});

// "Show original" routes the original image by the mirror's state:
// main viewer while the mirror is closed, mirror only while it is open
// (see updatePreviewSrc). Closing the mirror while the original is
// shown there resets the toggle.
showOriginalBtn.addEventListener('click', () => {
    showOriginalBtn.classList.toggle('active');
    updatePreviewSrc();
});
// Whether the transform panel is open (ResizeObserver, global shortcuts).
export const isTransformActive = () => transformActive;

// The LFO animation drives a light re-render through this hook (the loop
// lives in lfo.js, the renderer here). While the transform panel is open the
// viewer shows its own live preview, so the LFOs stop repainting the grid.
configureLfo({
    requestRefresh: () => refresh(true),
    isPaused: () => transformActive,
});

// Re-renders the dimensions line on locale change (main.js's handler).
export function refreshDimensionsInfo() {
    if (lastDimensionsInfo) {
        dimensionsInfo.textContent = t('controls.dimensionsInfo', lastDimensionsInfo);
    }
}
