import { initI18n, t, translateError, getLocale, setLocale, AVAILABLE_LOCALES } from './core/i18n.js';
import { loadTemplates } from './core/templates.js';
import { MUTE_GLYPH } from './core/geometry.js';
import { seedZoneOrder } from './core/geometry.js';
import { rgbToTslStr } from './core/utils.js';
import { midiNoteToNameHtml } from './core/utils.js';
import { createChrono } from './core/timing.js';
import { appEvents } from './core/state.js';
import { viewer } from './core/state.js';
import { registerShortcut, registerEscape, runEscapeChain, digitIndex, SCOPE } from './core/shortcuts.js';
import { installFocusPolicy, enterConsumed, spaceConsumed, digitConsumed, isTextEntry } from './core/focus.js';
import { undo, redo, resetHistory, setHistoryDepth } from './synth/history.js';
import {
    synthNames, synthColors, synthHighlights,
    synthCursors, synthCursorGrid, synthCursorMuted, synthEffectExcluded,
    clearSynthRegistry,
} from './core/state.js';
import {
    sliderToPosterizeLevels, posterizeLevelsToSlider, sliderToDitherLevels,
} from './core/utils.js';
import { installInputStepper, setTrackpadThreshold } from './audio/stepper.js';
import { createTimeSignature, createLaunchQuantize } from './audio/metronome.js';
import { createMetronome, clampBpm } from './audio/metronome.js';
import { createMirror, MIRROR_SNAPSHOT_MAX_W } from './mirror/window.js';
import { createMirrorEffectControls } from './mirror/controls.js';
import { createSessionState, imageNameFromFileName, sessionHasContent, canSaveSession } from './session/session.js';
import { createRecoveryReporter } from './session/recovery.js';
import { showNotice } from './core/notice.js';
import { setSynthColors, setNoteRangeBounds, setScales, refreshScaleSelects, syncSynthScaleWithConfig } from './synth/model.js';
import { synthElementById } from './synth/model.js';
import { updateZonesLabel, updateAllSynthZonesLabels, updateNoteRangeInfo } from './synth/model.js';
import {
    addSynthZone, removeSynthZoneRect, toggleSynthMuteRect, removeSynthMuteRect,
} from './synth/selection.js';
import { programMap, programKey, refreshProgramDisplays } from './synth/model.js';
import { setSynthPlaying, setSynthState, retranslateSynthElement, syncEyeButton } from './synth/model.js';
import {
    resizeOverlay, drawSynthPixel, eraseSynthCursor, clearOverlay,
    redrawAllHighlights, redrawAllCursors,
} from './synth/selection.js';
import { createCursorLead } from './synth/cursor-lead.js';
import {
    zoneState, zoneDragRect,
    cellFromClientPoint, imagePointFromClient, drawZonePreview, scheduleLassoPreview,
    wandAddPixels, wandRemovePixels, wandToggleMutePixels, wandRemoveMutePixels,
    lassoAddPixels, lassoRemovePixels, lassoToggleMutePixels, lassoRemoveMutePixels,
    selectionMode, syncPickingUi,
    updateHoverPreview, hideGridNoteHover,
} from './synth/selection.js';
import {
    createSynthElement, onSynthPlayClick, syncPlayAllButton,
    setSynthControlsLocked, startSynthsPlayback, stopSynthPlayback,
    renumberSynthIds, configureSynthCards,
    toggleSynthMute, cancelTransientTools, setActiveSynth, clearActiveSynth,
    refreshAccentGrids, refreshMidiPortSelects, updateHueRuler, resetSynthCursor,
    applyPlayPattern, markPlayPatternStep, clearPlayPatternStep,
    getWandTolerance, setWandTolerance,
} from './synth/cards.js';
import { initSynthMenu } from './synth/menu.js';
import { initHighlights, invalidateHighlight, resetHighlights } from './synth/highlight.js';
import { initScenes, resetScenes, restoreScenes, getScenesSession } from './synth/scenes.js';
import './core/shortcuts-dialog.js';
import { initUpdater } from './core/updater.js';
import { initQuickstart } from './core/quickstart.js';
import {
    syncLabels, updatePreviewSrc, refresh, exitCropMode, closeTransformPanel,
    isTransformActive, redrawTransformOverlay,
    cropState, cropDragTargetAt, updateCropDrag, drawCropOverlay,
    applyCropRatioToRect, clampCropRect, CROP_HANDLE_CURSORS,
    cropApplyBtn, transformApplyBtn, refreshDimensionsInfo, configureImageEditor,
    startDocumentFromImage, invalidateRender,
} from './image/editor.js';
import {
    canPan, isSpacePanModifier, isPanning, syncViewerSurfaces, configureZoom,
} from './image/zoom.js';
import { initLfos, getLfoSession, applyLfoSession, retranslateLfos, refreshLfoFreqLabels, unregisterLfoTargetsByPrefix, configureLfo, refreshLoopState } from './image/lfo.js';
import { createVisibilityWatcher } from './core/visibility.js';

const { invoke } = window.__TAURI__.core;

await initI18n();

// Load the editable HTML layout templates (src/templates/*.html) once,
// before any synth card gets built. Without them no synth UI can be
// built: surface the failure visibly instead of silently dying into a
// zombie window with dead buttons, then stop the module.
try {
    await loadTemplates();
} catch (err) {
    console.error('Error while loading the HTML templates:', err);
    alert(translateError(err));
    throw err;
}

// ---------- Language switcher ----------
function renderLanguageSwitcher() {
    const container = document.querySelector('#language-switcher');
    if (!container) return;
    const current = getLocale();
    container.innerHTML = `
        <select id="language-select" aria-label="Language">
            ${AVAILABLE_LOCALES.map(l => {
                // We read each locale's own display name via a tiny lookup,
                // falling back to the code if unavailable.
                return `<option value="${l.code}" ${l.code === current ? 'selected' : ''}>${localeDisplayName(l.code)}</option>`;
            }).join('')}
        </select>
    `;
    container.querySelector('#language-select').addEventListener('change', (e) => {
        setLocale(e.target.value);
    });
}

// Display names are hardcoded here (not translated) so a language always
// shows its own name (e.g. "Français" stays "Français" no matter the
// active locale). Add an entry here when adding a new language.
const LOCALE_DISPLAY_NAMES = { en: 'English', fr: 'Français' };
function localeDisplayName(code) {
    return LOCALE_DISPLAY_NAMES[code] || code.toUpperCase();
}

renderLanguageSwitcher();


// ---------- Global configuration ----------
// The BPM input is initialized with the persisted default; the config file
// itself is hand-edited via the gear button in the footer. Once opened from
// there, the backend watches the file: a save reloads it live and the
// `config-reloaded` event re-applies it here. The live tempo is the UI's, so
// `default_bpm` is only applied at startup.

// Applies a config payload to the live UI. Shared by the startup load and
// the live reload; the tempo is deliberately not part of it (see above).
function applyConfig(config, { syncScales = false } = {}) {
    // Trackpad scroll feel of the wheel-driven steppers (BPM, sliders,
    // synth volume): accumulated deltas per increment. The backend
    // already clamps the persisted value; validate defensively anyway.
    setTrackpadThreshold(config.wheel_trackpad_threshold);
    if (Array.isArray(config.synth_colors) && config.synth_colors.length > 0) {
        setSynthColors(config.synth_colors);
    }
    if (Array.isArray(config.note_range_bounds) && config.note_range_bounds.length === 3) {
        setNoteRangeBounds(config.note_range_bounds.map(([lo, hi]) => {
            const l = Math.min(Number(lo), Number(hi));
            const h = Math.max(Number(lo), Number(hi));
            return [Math.max(0, Math.min(127, l)), Math.max(0, Math.min(127, h))];
        }));
    }
    // Scales: unusable entries are dropped, the menu follows the array
    // order. Synth cards created before the config arrived are refreshed.
    // On a hot reload, a synth whose scale name still exists receives the
    // edited notes; a scale removed/renamed keeps the session's own copy.
    if (Array.isArray(config.scales)) {
        setScales(config.scales);
    }
    document.querySelectorAll('.synth-block').forEach(el => {
        refreshScaleSelects(el);
        if (syncScales) syncSynthScaleWithConfig(el);
        updateNoteRangeInfo(Number(el.dataset.synthId));
        updateHueRuler(el);
    });
    // The note-range bounds feed the pixel → note mapping: an edited config
    // file must repaint the highlight too.
    invalidateHighlight();
    // Global time signature: persisted by the backend, applied live. The
    // cards created before the config arrived are re-rendered for it, and
    // the metronome's beat ring is built at rest (one dot per beat unit).
    timeSignature.hydrate(config.time_signature);
    metronome.setBeatsPerBar(Number(String(config.time_signature).split('/')[0]));
    refreshAccentGrids();
    // Play patterns are counted in N-step sections: re-render them once the
    // new signature is in place (their remapped values follow through the
    // `synth-play-pattern` event).
    document.querySelectorAll('.synth-block').forEach(el => {
        if (el._playPattern) applyPlayPattern(el, el._playPattern);
    });
    // Undo/redo history depth for zone/silence edits
    setHistoryDepth(config.undo_depth);
    // Cursor lead: how far ahead of the sound the playhead is drawn (0 =
    // the historical behavior, the cursor follows the played pixel)
    cursorLead.setLeadMs(config.cursor_lead_ms);
    // The metronome tick display (LED, ring, armed-synth pulse) follows the
    // same visual-vs-sound offset as the playback cursors
    metronome.setLeadMs(config.cursor_lead_ms);
}

// The payload is kept as a promise: the quickstart guide, opened at startup
// below, reads its dismissed version from it instead of calling get_config
// a second time.
const configPromise = invoke('get_config');
configPromise.then(config => {
    metronome.setBpm(config.default_bpm);
    applyConfig(config);
}).catch(err => console.error('Error in get_config:', err));

// Live reload: the backend watcher detected a save of the config file.
window.__TAURI__.event.listen('config-reloaded', (event) => {
    applyConfig(event.payload, { syncScales: true });
    flashConfigButton();
}).catch(err => console.error('Error in config-reloaded listener:', err));

// Transient green confirmation on the config button (same pattern as the
// template-saved flash in synth/menu.js).
function flashConfigButton() {
    const btn = document.querySelector('#open-config-btn');
    if (!btn) return;
    btn.classList.add('config-reloaded');
    setTimeout(() => btn.classList.remove('config-reloaded'), 1000);
}

document.querySelector('#open-config-btn').addEventListener('click', () => {
    invoke('open_config_file')
        .catch(err => console.error('Error in open_config_file:', err));
});

// Re-apply translations everywhere (static markup + dynamically created
// synth cards) whenever the locale changes.
window.addEventListener('locale-changed', () => {
    renderLanguageSwitcher();
    document.querySelectorAll('.synth-block').forEach(el => retranslateSynthElement(el));
    if (typeof syncLabels === 'function') syncLabels();
    retranslateLfos();
    refreshDimensionsInfo();
    if (typeof syncPlayAllButton === 'function') syncPlayAllButton();
    // The tempo state's label (external clock) is locale-dependent too
    metronome.refreshTempoState();
});

// ---------- Contextual help mode (live-help button) ----------
// When active, hovering any element carrying a data-i18n-title opens a
// detailed help window instead of the native tooltip. Detailed texts live
// under the "help.*" i18n keys; elements without one fall back to their
// short tooltip text as the heading.
const liveHelpBtn = document.querySelector('#live-help-btn');

const helpPopup = document.createElement('div');
helpPopup.id = 'help-popup';
// The class is what carries the popover's styling (position: fixed, size,
// colors): it must be on the element from the start, otherwise the very
// first show would render an unstyled block in the document flow.
helpPopup.className = 'help-popup hidden';
helpPopup.innerHTML = '<h3 class="help-heading"></h3><p class="help-body"></p>';
document.body.appendChild(helpPopup);

let helpModeEnabled = false;
let helpTarget = null;
let helpTargetTitle = '';

// The native tooltip of the element we cover is saved and restored, so the
// two never overlap while help mode is on.
function restoreHelpTargetTitle() {
    if (helpTarget) {
        helpTarget.title = helpTargetTitle;
        helpTarget = null;
        helpTargetTitle = '';
    }
}

function hideHelpPopup() {
    restoreHelpTargetTitle();
    helpPopup.classList.add('hidden');
}

function setHelpMode(enabled) {
    helpModeEnabled = enabled;
    liveHelpBtn.classList.toggle('active', enabled);
    if (!enabled) hideHelpPopup();
}

function showHelpPopup(target) {
    restoreHelpTargetTitle();
    helpTarget = target;
    helpTargetTitle = target.title;
    target.title = '';

    const detailed = t(`help.${target.dataset.i18nTitle}`);
    const hasDetailed = detailed !== `help.${target.dataset.i18nTitle}`;
    helpPopup.querySelector('.help-heading').textContent = helpTargetTitle;
    const body = helpPopup.querySelector('.help-body');
    body.textContent = hasDetailed ? detailed : '';
    body.classList.toggle('hidden', !hasDetailed);

    helpPopup.classList.remove('hidden');

    // Below the target (above if it overflows), clamped to the viewport
    const rect = target.getBoundingClientRect();
    const x = Math.min(Math.max(8, rect.left), window.innerWidth - helpPopup.offsetWidth - 8);
    let y = rect.bottom + 6;
    if (y + helpPopup.offsetHeight > window.innerHeight) {
        y = rect.top - helpPopup.offsetHeight - 6;
    }
    helpPopup.style.left = `${x}px`;
    helpPopup.style.top = `${Math.max(8, y)}px`;
}

liveHelpBtn.addEventListener('click', () => setHelpMode(!helpModeEnabled));

document.addEventListener('mouseover', (e) => {
    if (!helpModeEnabled) return;
    const target = e.target.closest('[data-i18n-title]');
    if (target === helpTarget) return;
    if (target) showHelpPopup(target);
    else hideHelpPopup();
});

// Leaving help mode is the lowest-priority Escape target (see the shortcut
// registry): momentary popovers and active modes are cancelled first.
registerEscape(10, () => helpModeEnabled, () => setHelpMode(false));

// ---------- Elements ----------
const openBtn         = document.querySelector('#open-btn');
const resetBtn        = document.querySelector('#reset-btn');
const rotateBtn       = document.querySelector('#rotate-img-btn');
const cropBtn         = document.querySelector('#crop-img-btn');
const transformBtn    = document.querySelector('#transform-img-btn');
const showOriginalBtn = document.querySelector('#show-original-btn');
const viewerEmpty     = document.querySelector('#viewer-empty');
const pixelOverlay    = document.querySelector('#pixel-overlay');

const gridSlider      = document.querySelector('#grid-width');

const vibrance        = document.querySelector('#vibrance');
const contrast        = document.querySelector('#contrast');
const brightness      = document.querySelector('#brightness');
const posterize       = document.querySelector('#posterize');
const texture         = document.querySelector('#texture');
const clarity         = document.querySelector('#clarity');
const simplify        = document.querySelector('#simplify');
const autoLevelsBtn   = document.querySelector('#auto-levels-btn');
const ditherBtn       = document.querySelector('#dither-btn');

// Image controls to lock while a synthesizer is playing
// (the "Show original" button is intentionally excluded, and the value
// sliders contrast/brightness/vibrance/posterize/texture/clarity/simplify —
// plus the auto-levels toggle — stay editable: they only change pixel
// values, which the playback step re-reads fresh. The grid width is
// locked: resizing the grid while synths play would move their zones
// and playheads mid-flight; at rest the zones simply stay where they
// are — clipped to the new grid, erased when fully outside).
// Opening is locked too: a file open replaces the whole document, so the
// transport must be stopped first.
const imageLockControls = [openBtn, resetBtn, rotateBtn, cropBtn, transformBtn, gridSlider];

// True while at least one synthesizer is playing or armed (waiting for its
// launch boundary): an armed synth keeps the metronome running so it can
// actually start, and the image controls stay locked until it stops.
function anySynthPlaying() {
    return synthListBody.querySelectorAll('.synth-play.active, .synth-play.armed').length > 0;
}

// Locks/unlocks image controls depending on whether a synth is playing
function updateImageControlsLockState() {
    const anyPlaying = anySynthPlaying();
    if (anyPlaying) {
        exitCropMode();
        closeTransformPanel();
    }
    imageLockControls.forEach(el => { el.disabled = anyPlaying; });
    document.querySelector('#controls').classList.toggle('locked', anyPlaying);
    // Every play-state transition flows through here (synth start/stop,
    // play all, panic, automatic end-of-sequence stop, synth removal,
    // session restore) — the chrono rides along the same central hook,
    // decoupled through the event bus
    appEvents.emit('play-state-changed', anyPlaying);
}

// ---------- Chrono ----------
// Elapsed-play timer (see core/timing.js): bound to its display and reset
// button, probing the play state through anySynthPlaying.
const chrono = createChrono({
    display: document.querySelector('#chrono .timer'),
    resetButton: document.querySelector('#reset-timer'),
    isPlaying: anySynthPlaying,
});
appEvents.on('play-state-changed', () => chrono.sync());
// Every play-state transition (start/stop, play all, panic, end of sequence,
// removal, session load) flows through updateImageControlsLockState, which
// emits this event: keeping the play-all button on the same hook guarantees
// its colour never lags the actual state.
appEvents.on('play-state-changed', () => syncPlayAllButton());


// Escape cancels the topmost transient UI only — press it again to go
// deeper. The other targets (crop, transform, zone picking) register their
// own handlers from their modules; this file owns the popovers and the
// single global Escape binding that runs the chain.
registerEscape(50,
    () => !!document.querySelector('.synth-color-picker:not(.hidden)'),
    () => document.querySelectorAll('.synth-color-picker').forEach(p => p.classList.add('hidden')));

// ---------- Global shortcuts ----------
// Declarative bindings handled by core/shortcuts.js (single listener, modal
// scope, auto-repeat ignored). Enter commits the pending crop or perspective
// correction (the buttons' own guards make it a no-op when nothing is
// pending). Space toggles every synth, Shift+Space is the panic kill switch.
// Bare 1-8 expand the N-th synth's card (like clicking its tab);
// Cmd/Ctrl+1-8 toggle its playback from any focus (even a text field);
// Alt+1-8 mute/unmute it; Cmd/Ctrl+Alt+1-8 rewind its playhead. The digit
// is resolved by digitIndex (core/shortcuts.js), robust to the keyboard
// layout and to Option rewriting `event.key`; Space and the bare digits
// yield to widgets that consume them (see core/focus.js).
// Note: Cmd+M would be reserved by a standard macOS menu (minimize) if one
// is ever added.
// Adding, changing or removing a shortcut (here, in image/editor.js or a
// mouse gesture): update the static list of the shortcuts dialog too
// (#shortcuts-modal in index.html, shortcuts.* i18n keys).
// Physical digit pressed (1-8) is resolved by digitIndex (core/shortcuts.js),
// which is layout- and modifier-independent (see its comment).
function nthSynthBlock(index) {
    if (!index) return null;
    const blocks = Array.from(synthListBody.querySelectorAll('.synth-block'));
    return blocks[index - 1] || null;
}

registerShortcut({
    id: 'commit-crop-transform', key: 'Enter', scope: SCOPE.GLOBAL,
    when: e => !enterConsumed(e.target),
    run: () => {
        if (cropState.mode) cropApplyBtn.click();
        else if (isTransformActive()) transformApplyBtn.click();
    },
});

registerShortcut({
    id: 'play-all', key: ' ', scope: SCOPE.GLOBAL, primary: false, alt: false, shift: false,
    // With a zone tool armed over a magnified image, Space is the pan
    // modifier (see image/zoom.js)
    when: e => !spaceConsumed(e.target) && !isSpacePanModifier(),
    run: () => playAllBtn.click(),
});

registerShortcut({
    id: 'panic', key: ' ', scope: SCOPE.GLOBAL, primary: false, alt: false, shift: true,
    when: e => !spaceConsumed(e.target),
    run: () => panicBtn.click(),
});

registerShortcut({
    id: 'synth-reveal', match: e => digitIndex(e) > 0, scope: SCOPE.GLOBAL, primary: false, alt: false,
    when: e => !digitConsumed(e.target),
    run: e => {
        const el = nthSynthBlock(digitIndex(e));
        if (el) setActiveSynth(Number(el.dataset.synthId));
    },
});

registerShortcut({
    id: 'synth-toggle', match: e => digitIndex(e) > 0, scope: SCOPE.GLOBAL, primary: true, alt: false,
    run: e => {
        const el = nthSynthBlock(digitIndex(e));
        if (el) onSynthPlayClick(Number(el.dataset.synthId), el);
    },
});

registerShortcut({
    id: 'synth-mute', match: e => digitIndex(e) > 0, scope: SCOPE.GLOBAL, primary: false, alt: true,
    run: e => {
        const el = nthSynthBlock(digitIndex(e));
        if (el) toggleSynthMute(Number(el.dataset.synthId));
    },
});

// Cmd/Ctrl+Alt+digit: rewind the N-th synth. Not Shift+Cmd+digit, which
// on AZERTY (digits typed with Shift) cannot be told apart from Cmd+digit.
registerShortcut({
    id: 'synth-rewind', match: e => digitIndex(e) > 0, scope: SCOPE.GLOBAL, primary: true, alt: true,
    run: e => {
        const el = nthSynthBlock(digitIndex(e));
        if (el) resetSynthCursor(Number(el.dataset.synthId));
    },
});

registerShortcut({
    id: 'toggle-mirror', key: 'm', scope: SCOPE.GLOBAL, primary: true, alt: false,
    run: () => document.querySelector('#fullscreen-btn').click(),
});

// Escape runs the topmost-only cancellation chain (see core/shortcuts.js).
// `preventDefault: false`: when the chain has nothing to cancel, Escape must
// keep its native meaning (closing a focused select popup, exiting the OS
// fullscreen…).
registerShortcut({
    id: 'escape', key: 'Escape', scope: SCOPE.GLOBAL, preventDefault: false,
    run: () => runEscapeChain(),
});

// A window that loses focus must not keep a tool armed (zone picking, remove
// confirmation, help mode): the user comes back to a clean state.
window.addEventListener('blur', () => cancelTransientTools());

installFocusPolicy();

// The zoom module needs to know when a modal editor owns the left-drag
// (crop / transform): panning is disabled then (see image/zoom.js).
configureZoom({ isModalEditorActive: () => cropState.mode || isTransformActive() });

pixelOverlay.addEventListener('mousedown', (e) => {
    // A left-drag pans the image (see image/zoom.js): never start a
    // zone edit underneath. Handled on #image-viewer, which receives the
    // event whether or not a tool makes the overlay interactive.
    if (canPan()) return;
    if (cropState.mode) {
        if (!viewer.hasImage) return;
        e.preventDefault(); // prevents image dragging during selection
        const rect = pixelOverlay.getBoundingClientRect();
        const px = e.clientX - rect.left;
        const py = e.clientY - rect.top;
        const target = cropDragTargetAt(px, py);
        if (target.kind === 'new') {
            cropState.drag = { kind: 'new', handle: null, startX: px, startY: py, orig: null };
            cropState.rect = { x: px, y: py, w: 0, h: 0 };
        } else {
            // Moving or resizing keeps the frame grabbed at press
            cropState.drag = {
                kind: target.kind,
                handle: target.handle,
                startX: px,
                startY: py,
                orig: { ...cropState.rect },
            };
        }
        drawCropOverlay();
        return;
    }
    // The second click of a double-click (the viewer zoom reset) must not
    // toggle a single-cell zone.
    if (e.detail > 1) return;
    if (!zoneState.pick || !viewer.hasImage) return;
    const cell = cellFromClientPoint(e.clientX, e.clientY);
    if (!cell) return;
    e.preventDefault(); // prevents image dragging during selection
    // The modifiers decide the editing mode (add / remove / toggle
    // silences / remove silences); capture them now, they can still change
    // mid-drag (the key listeners update the drag state live).
    const alt = e.altKey || zoneState.altHeld;
    const shift = e.shiftKey || zoneState.shiftHeld;
    const mode = selectionMode(alt, shift);
    // Keep the held-key flags in sync with the physical state, so the
    // cursor reflects the mode even if a key event was missed.
    zoneState.altHeld = alt;
    zoneState.shiftHeld = shift;
    syncPickingUi();
    if (zoneState.pick.mode === 'lasso') {
        const pt = imagePointFromClient(e.clientX, e.clientY);
        zoneState.lasso = { id: zoneState.pick.id, points: [pt], start: cell, alt, shift };
    } else if (zoneState.pick.mode === 'wand') {
        // The wand commits on the click itself — no drag state, so the
        // mousemove/mouseup listeners stay no-ops. The tolerance is read
        // from the armed card's input at click time.
        const card = zoneState.pick.btn.closest('.synth-block');
        const raw = parseInt(card?.querySelector('.magic-wand-tolerance')?.value, 10);
        const tolerance = Math.max(1, Math.min(255, Number.isFinite(raw) ? raw : 32));
        const id = zoneState.pick.id;
        const adjacent = zoneState.pick.adjacent;
        const changed =
            mode === 'remove'    ? wandRemovePixels(id, cell, tolerance, adjacent)
          : mode === 'silence'   ? wandToggleMutePixels(id, cell, tolerance, adjacent)
          : mode === 'unsilence' ? wandRemoveMutePixels(id, cell, tolerance, adjacent)
          :                        wandAddPixels(id, cell, tolerance, adjacent);
        if (changed) redrawAllHighlights();
        return;
    } else {
        zoneState.drag = { id: zoneState.pick.id, start: cell, cur: cell, alt, shift };
    }
});

pixelOverlay.addEventListener('mousemove', (e) => {
    if (isPanning()) return;
    if (cropState.mode && !cropState.drag) {
        // Hover feedback: the cursor hints at what a press would grab
        const rect = pixelOverlay.getBoundingClientRect();
        const target = cropDragTargetAt(e.clientX - rect.left, e.clientY - rect.top);
        pixelOverlay.style.cursor = target.kind === 'move' ? 'move'
            : target.kind === 'resize' ? CROP_HANDLE_CURSORS[target.handle]
            : 'crosshair';
    }
    if (cropState.drag) {
        const rect = pixelOverlay.getBoundingClientRect();
        const cx = e.clientX - rect.left;
        const cy = e.clientY - rect.top;
        cropState.rect = updateCropDrag(cx, cy);
        drawCropOverlay();
        return;
    }
    // Hover preview: the note under the cursor (hover-note mode) and/or the
    // exact pixel + editing mode of an armed zone tool. Runs on every move;
    // it no-ops and hides itself when neither mode is active.
    updateHoverPreview(e.clientX, e.clientY);
    if (!zoneState.drag && !zoneState.lasso) return;
    if (zoneState.lasso) {
        const pt = imagePointFromClient(e.clientX, e.clientY);
        // Ignore duplicate consecutive points (same mousemove batch)
        const last = zoneState.lasso.points[zoneState.lasso.points.length - 1];
        if (!last || pt.x !== last.x || pt.y !== last.y) {
            zoneState.lasso.points.push(pt);
            // The enclosed-cell computation is heavier than a rectangle:
            // coalesce the redraw onto the next animation frame.
            scheduleLassoPreview();
        }
        return;
    }
    const cell = cellFromClientPoint(e.clientX, e.clientY);
    if (!cell) return;
    zoneState.drag.cur = cell;
    redrawAllHighlights();
    drawZonePreview();
});

// Leaving the image hides the hover-note label and its cell outline.
pixelOverlay.addEventListener('mouseleave', () => hideGridNoteHover());

window.addEventListener('mouseup', (e) => {
    if (isPanning()) return; // pan ends on its own mouseup (zoom.js)
    if (cropState.drag) {
        const wasNewFrame = cropState.drag.kind === 'new';
        cropState.drag = null;
        // A degenerate rect (simple click, no real drag) is discarded
        if (wasNewFrame && cropState.rect && cropState.rect.w < 3 && cropState.rect.h < 3) cropState.rect = null;
        cropApplyBtn.disabled = !cropState.rect;
        drawCropOverlay();
        return;
    }
    if (!zoneState.drag && !zoneState.lasso) return;
    if (zoneState.lasso) {
        const { id, points, start, alt, shift } = zoneState.lasso;
        zoneState.lasso = null;
        // Close the shape with a straight line back to the start, then
        // apply the effective mode to every enclosed pixel (boundary
        // included).
        if (points.length > 0) {
            const mode = selectionMode(alt, shift);
            if (mode === 'remove')         lassoRemovePixels(id, points, start);
            else if (mode === 'silence')   lassoToggleMutePixels(id, points, start);
            else if (mode === 'unsilence') lassoRemoveMutePixels(id, points, start);
            else                           lassoAddPixels(id, points, start);
        }
        // Always redraw: clears the in-progress cell preview even when the
        // gesture changed nothing.
        redrawAllHighlights();
        return;
    }
    const { id, alt, shift } = zoneState.drag;
    const rect = zoneDragRect();
    zoneState.drag = null;
    if (rect) {
        // The mode is explicit: default adds (union), Alt removes,
        // Shift toggles the silences of the selected pixels covered, and
        // Alt+Shift removes them. A single pixel works too.
        const mode = selectionMode(alt, shift);
        if (mode === 'remove')         removeSynthZoneRect(id, rect);
        else if (mode === 'silence')   toggleSynthMuteRect(id, rect);
        else if (mode === 'unsilence') removeSynthMuteRect(id, rect);
        else                           addSynthZone(id, rect);
    }
    redrawAllHighlights();
});



new ResizeObserver(() => {
    resizeOverlay();
    syncViewerSurfaces(); // the zoom stays centered on its image fraction
    clearOverlay();
    if (cropState.mode) {
        // The overlay was resized: overlay pixels changed meaning, re-fit the
        // frame inside the image bounds (ratio re-applied when locked)
        if (cropState.rect) cropState.rect = cropState.ratio ? applyCropRatioToRect(cropState.rect) : clampCropRect(cropState.rect);
        drawCropOverlay();
    }
    else if (isTransformActive()) redrawTransformOverlay();
    else {
        // Resizing the canvases wiped their content: the persistent
        // highlights must be repainted — without this, any layout
        // change (window resize, synth list growing past the fold — a
        // session load reflows the page) erases the zones until the
        // next edit. Active playheads come back on the next tick.
        redrawAllHighlights();
    }
}).observe(pixelOverlay);

// ---------- State ----------
// The loaded image and the current grid dimensions live in core/state.js
// (imported `viewer`).

// Current column count, derived from the grid slider and the original width

// ---------- Session save / open ----------
const saveSessionBtn = document.querySelector('#save-session-btn');

// Number of synth cards currently in the stack (the UI's source of truth).
const synthCount = () =>
    document.querySelectorAll('.synth-list-body .synth-block').length;

// The minimum content a session file can hold: an image and a synth.
const hasSaveableContent = () => sessionHasContent({
    hasImage: viewer.hasImage,
    synthCount: synthCount(),
});

// The save button is enabled only for a saveable document that holds
// unsaved changes. It follows the dirty flag (through the session state's
// onDirtyChange hook) and the synth composition ('synth-list-changed'):
// adding the first synth marks the session dirty before the card enters
// the DOM, so the event is what enables the button at that point.
function syncSaveSessionButton() {
    saveSessionBtn.disabled = !canSaveSession({
        hasImage: viewer.hasImage,
        synthCount: synthCount(),
        dirty: sessionState.isDirty(),
    });
}

// Session lifecycle state (path/name, dirty flag, title, unsaved modal,
// close confirmation): see session/session.js. The recovery reporter is
// created further down (it needs the mirror and the session state), so the
// edit hook only resolves it lazily.
let recoveryReporter = null;
const sessionState = createSessionState({
    getMetronomeInput: () => metronome.getInput(),
    isProjectionOpen: () => mirror.isOpen(),
    closeProjection: () => mirror.destroy(),
    saveSession: () => saveCurrentSession(),
    hasSaveableContent,
    onDirtyChange: syncSaveSessionButton,
    onEdit: () => recoveryReporter?.schedule(),
});
sessionState.refreshTitle();
syncSaveSessionButton();
appEvents.on('synth-list-changed', syncSaveSessionButton);
// Modules that mutate saved state without holding the session instance
// (zone edits, synth commands) mark the session dirty through the bus.
appEvents.on('session-dirty', () => sessionState.markDirty());

// Auto-update: the footer button opens the install modal; the startup check
// marks the window title (and the button) when a newer release exists.
initUpdater({ onUpdateAvailable: (version) => sessionState.setUpdateAvailable(version) });

// Collects the frontend-owned state (metronome tempo, image sliders, synth
// colors in display order); the backend owns the rest (image, synths).
function buildSessionUi() {
    const dither = ditherBtn.classList.contains('active');
    const simplifyValue = Number(simplify.value);
    return {
        bpm: clampBpm(metronome.getBpm()),
        grid_slider: Number(gridSlider.value),
        contrast: Number(contrast.value),
        brightness: Number(brightness.value),
        vibrance: Number(vibrance.value),
        posterize_levels: sliderToPosterizeLevels(Number(posterize.value)),
        texture: Number(texture.value),
        clarity: Number(clarity.value),
        simplify: simplifyValue,
        auto_levels: autoLevelsBtn.classList.contains('active'),
        dither,
        // The dither settings share the posterize/simplify sliders: mirror
        // them into the legacy dither fields so older builds still read the
        // intended levels and diffusion.
        dither_levels: sliderToDitherLevels(Number(posterize.value)),
        dither_strength: simplifyValue,
        mirror_zones_mode: mirror.getZonesMode(),
        mirror_effect: mirror.getEffect(),
        mirror_effect_options: mirror.getEffectOptions(),
        mirror_effect_synths: Array.from(synthEffectExcluded),
        ...getLfoSession(),
        // Shared color tolerance of the magic-wand tool (one value for every
        // card, see synth/cards.js).
        wand_tolerance: getWandTolerance(),
        synth_colors: Array.from(synthListBody.querySelectorAll('.synth-block')).map(el => ({
            id: Number(el.dataset.synthId),
            color: synthColors.get(Number(el.dataset.synthId)),
        })),
        ...getScenesSession(),
    };
}

// Saves the session: to the current file when there is one (direct
// update), otherwise through a native Save As dialog. Returns false
// when the dialog was canceled or the write failed (the caller then
// keeps the session open).
async function saveCurrentSession() {
    try {
        const path = await invoke('save_session', { ui: buildSessionUi(), path: sessionState.getPath() });
        if (!path) return false; // save dialog canceled
        sessionState.setPath(path);
        sessionState.setDirty(false);
        // The document now has a file: the recovery snapshot follows, so a
        // crash right after a save still knows where to re-save.
        recoveryReporter?.schedule();
        return true;
    } catch (err) {
        console.error('Error while saving the session:', err);
        alert(translateError(err));
        return false;
    }
}

saveSessionBtn.addEventListener('click', () => saveCurrentSession());

// Removes every synth card and the frontend state that goes with it. The
// backend side is handled by the caller: clear_synths for a new document,
// or already replaced by the session restore.
function teardownSynthUi() {
    exitCropMode();
    closeTransformPanel();
    unregisterLfoTargetsByPrefix('synth:'); // drop the old cards' LFO targets
    synthListBody.querySelectorAll('.synth-block').forEach(el => el.remove());
    synthTabs.querySelectorAll('.synth-tab').forEach(el => el.remove());
    clearSynthRegistry();
    clearActiveSynth();
    resetHighlights(); // the picture is not saved: a new document starts off
    resetScenes();
    placeholder.classList.remove('hidden');
    // Every card is gone: no tool, pending removal or hover preview may
    // survive the rebuild.
    cancelTransientTools();
    syncPlayAllButton();
    updateImageControlsLockState();
    redrawAllHighlights(); // erase the zones of the removed synths
    appEvents.emit('synth-list-changed');
}

// Rebuilds the whole UI from a loaded session. The backend already holds
// the session's image and synths (the session restore swapped them) and
// the transport was stopped by openFile.
//
// `live` is the crash-recovery path (see restoreLiveSession): the engine is
// untouched and may be playing, so the transport is adopted instead of
// stopped, and the document keeps its own path / dirty flag.
async function applyLoadedSession(session, { live = false } = {}) {
    // The whole UI rebuild below assigns values programmatically: the
    // dirty tracking must not see it as user edits
    sessionState.beginRestore();

    try {
        if (!live) metronome.markStopped();
        teardownSynthUi();

        // Restore the image and its processing settings (the backend already
        // holds the original: refresh re-derives the processed grid)
        viewer.origWidth = session.orig_width;
        viewer.origHeight = session.orig_height;
        viewer.originalPng = session.image_base64;
        viewer.hasImage = true;
        gridSlider.value = session.image_settings.grid_slider;
        contrast.value = session.image_settings.contrast;
        brightness.value = session.image_settings.brightness;
        vibrance.value = session.image_settings.vibrance ?? 0;
        posterize.value = posterizeLevelsToSlider(session.image_settings.posterize_levels);
        texture.value = session.image_settings.texture ?? 0;
        clarity.value = session.image_settings.clarity ?? 0;
        simplify.value = session.image_settings.simplify ?? 0;
        autoLevelsBtn.classList.toggle('active', session.image_settings.auto_levels ?? false);
        const restoredDither = session.image_settings.dither ?? false;
        // The dither settings share the posterize/simplify sliders: when the
        // session was saved with dithering on, those sliders held its levels
        // and diffusion. Restoring the dither fields also migrates sessions
        // saved before the sliders were shared.
        if (restoredDither) {
            posterize.value = posterizeLevelsToSlider(session.image_settings.dither_levels);
            simplify.value = session.image_settings.dither_strength ?? 0;
        }
        ditherBtn.classList.toggle('active', restoredDither);
        mirror.setZonesMode(session.image_settings.mirror_zones_mode);
        // Projection effect: an id saved by a newer version falls back to
        // the no-op effect (see setEffect); the options ride along when
        // the effect declares them. The excluded synths are restored as
        // raw ids — a session file with legacy id gaps is renumbered after
        // this point, and the renumbering re-keys the set (the ids are
        // positions, see cards.js).
        mirror.setEffect(session.image_settings.mirror_effect ?? 'none');
        mirror.setEffectOptions(session.image_settings.mirror_effect_options ?? {});
        synthEffectExcluded.clear();
        for (const id of session.image_settings.mirror_effect_synths ?? []) {
            const n = Number(id);
            if (Number.isFinite(n)) synthEffectExcluded.add(n);
        }
        effectControls.sync();
        mirror.pushEffect();
        applyLfoSession(session.image_settings);
        showOriginalBtn.classList.remove('active');
        viewerEmpty.classList.add('hidden');
        syncLabels();
        // The plain refresh re-renders the processed grid at the session's
        // column count. updateAllSynthZones inside it is a no-op (the UI
        // synth list is still empty here): the synths restored by
        // load_session already hold their zones, in the session's own grid
        // coordinates, on the backend's side.
        // The backend already replaced the original image: force the render
        // even when the settings match the previous document's.
        invalidateRender();
        await refresh();

        // Restore the tempo, the launch quantization and the synths
        metronome.setBpm(session.bpm);
        launchQuantize.hydrate(session.launch_quantize ?? 'beat');
        // Shared wand tolerance: set before the cards are built, so each of
        // them starts with the session's value.
        setWandTolerance(session.image_settings.wand_tolerance ?? 32);
        if (session.synths.length > 0) {
            placeholder.classList.add('hidden');
            for (const s of session.synths) {
                // Pre-seed the name and color for createSynthElement to pick up
                synthColors.set(s.id, s.color);
                if (s.name) synthNames.set(s.id, s.name);
                // The saved programs were just resent by the backend: reflect
                // them in the display map (keyed by the synth's port/channel)
                if (s.program && Number.isInteger(s.program.program)) {
                    programMap.set(programKey(s.midi_port, s.channel), s.program);
                }
                // The synth settings are flattened into the session-synth object
                // (serde flatten), so `s` itself is the config to apply
                synthDevices.appendChild(createSynthElement(s.id, s));
                const hi = synthHighlights.get(s.id);
                if (hi) {
                    // Zones come as run-encoded components; the backend
                    // already holds them (load_session restored its side)
                    hi.zones = s.zones || [];
                    hi.muteZones = s.mute_zones || [];
                }
                updateZonesLabel(s.id);
            }
        }
        // Scenes reference the restored synth ids: restore them now, before
        // the renumbering below, so its re-keying event follows the same
        // old-id → new-id mapping as the rest of the synth registry.
        restoreScenes(session.scenes ?? []);
        if (session.synths.length > 0) {
            // New zones must never collide with the restored creation orders
            seedZoneOrder(Array.from(synthHighlights.values())
                .flatMap(hi => hi.zones.concat(hi.muteZones)));
            redrawAllHighlights();
            // Normalize the ids of legacy session files (possible gaps after
            // deletions): the ids must match the display order again
            await renumberSynthIds()
                .catch(err => console.error('Error in set_synth_order:', err));
        }

    } finally {
        // A failed restore must never leave the tracking disabled
        sessionState.endRestore();
    }

    // Drop the excluded ids the restored session does not know (a
    // hand-edited file, an id beyond the restored stack): an unknown id
    // would otherwise collide with a synth created later and exclude it
    // by surprise. The ids are final at this point — the renumbering
    // above already re-keyed the set.
    const liveIds = new Set(Array.from(synthListBody.querySelectorAll('.synth-block'))
        .map(el => Number(el.dataset.synthId)));
    let pruned = false;
    for (const id of [...synthEffectExcluded]) {
        if (!liveIds.has(id)) {
            synthEffectExcluded.delete(id);
            pruned = true;
        }
    }
    if (pruned) mirror.pushEffect(); // keep an open mirror in sync

    sessionState.setPath(session.path ?? null);
    // A live restore puts the document name and the unsaved-changes flag back
    // where they were: the crash did not save anything.
    if (live && !session.path && session.document_name) {
        sessionState.setDocumentName(session.document_name);
    }
    sessionState.setDirty(live ? !!session.dirty : false);
    resetHistory(); // a loaded session is a fresh undo baseline

    if (live) await adoptLiveTransport(session);
    // The rebuilt document is what a later crash must restore: report it now
    // rather than leaving the previous document's snapshot in place.
    recoveryReporter?.schedule();
    await recoveryReporter?.flush();
}

// Reattaches the rebuilt cards and the transport UI to what the engine is
// actually doing: a webview reload does not stop playback, so the synths
// the backend is still running must show as playing (and the metronome as
// running) instead of starting idle and silently diverging.
async function adoptLiveTransport(session) {
    for (const entry of session.playback ?? []) {
        const id = Number(entry?.id);
        if (!Number.isFinite(id)) continue;
        const state = entry.state === 'playing' || entry.state === 'armed' ? entry.state : 'stopped';
        setSynthState(id, state);
        const el = synthElementById(id);
        if (el) setSynthControlsLocked(el, state !== 'stopped');
    }
    syncPlayAllButton();
    updateImageControlsLockState();
    await metronome.syncRunning();
}

// Reattaches the whole UI to the live engine after a webview reload. Tauri
// reloads the page when the Web Content process dies (memory pressure,
// watchdog kill on a stuck main thread); the backend keeps the image, the
// synths and the transport running (see src-tauri/src/recovery.rs). The
// payload has the shape of a loaded session, plus the document's own path /
// dirty flag and each synth's transport state.
async function restoreLiveSession(session) {
    // The page's announcement high-water marks restarted with it: the
    // backend keeps counting, so the lead starts from a clean slate.
    cursorLead.cancelAll();
    await applyLoadedSession(session, { live: true });
    // The projection window was closed just above when it survived the
    // reload: tell the user how to get it back.
    showNotice(t(session.mirror_open
        ? 'session.restoredAfterReloadMirror'
        : 'session.restoredAfterReload'));
}

// Opening an image starts a new document: every synth and every image
// adjustment is dropped (the backend original was already replaced by
// open_picked_file). The document has no file yet and counts as unsaved,
// so closing or opening another file offers to save it. Until the first
// save, the title bar shows the image's name instead of a session name.
async function applyLoadedImageAsNewDocument(image, fileName) {
    sessionState.beginRestore();
    try {
        await invoke('clear_synths');
        teardownSynthUi();
        await startDocumentFromImage(image);
    } finally {
        sessionState.endRestore();
    }
    sessionState.setPath(null);
    sessionState.setDocumentName(imageNameFromFileName(fileName));
    sessionState.markDirty();
    // The replaced document is what a crash must restore from now on: drop
    // any pending report of the previous one by flushing immediately.
    recoveryReporter?.schedule();
    await recoveryReporter?.flush();
}

// The merged Open action: one native picker for images and sessions, then
// one apply step. Nothing is replaced until the file is validated; a
// modified session is offered to be saved first. Blocked while playing,
// like every image control: opening replaces the whole document.
let opening = false;
async function openFile() {
    if (opening || anySynthPlaying()) return;
    opening = true;
    try {
        const picked = await invoke('pick_open_file');
        if (!picked) return; // dialog canceled

        if (sessionState.canSave()) {
            const proceed = await sessionState.confirmDiscard(
                t('file.unsavedMessage', { name: picked.name }));
            if (!proceed) return; // the pending pick is overwritten next time
        }

        // Nothing has been touched yet: stop the transport, then apply.
        cursorLead.cancelAll();
        // The new document restarts every announcement sequence: the mirror's
        // own lead must forget its high-water marks too.
        mirror.pushRenumber([]);
        await invoke('panic_all')
            .catch(err => console.error('Error in panic_all:', err));
        await invoke('stop_metronome')
            .catch(err => console.error('Error in stop_metronome:', err));
        metronome.markStopped();

        const opened = await invoke('open_picked_file');
        if (opened.kind === 'image') await applyLoadedImageAsNewDocument(opened.image, picked.name);
        else await applyLoadedSession(opened.session);
    } catch (err) {
        console.error('Error while opening a file:', err);
        alert(translateError(err));
    } finally {
        opening = false;
    }
}

openBtn.addEventListener('click', () => openFile());

// ---------- Session shortcuts (Cmd/Ctrl+S, Cmd/Ctrl+O) ----------
// Global-scope bindings: the modal scope blocks them while the unsaved
// prompt is open (formerly they fired behind it).
registerShortcut({
    id: 'session-save', key: 's', scope: SCOPE.GLOBAL, primary: true, alt: false,
    // Same gate as the button: nothing saveable (or nothing changed) means
    // nothing to do. The unsaved-changes modal's own Save button is not
    // affected: it goes through sessionState.saveSession directly.
    run: () => {
        if (!saveSessionBtn.disabled) saveCurrentSession();
    },
});
registerShortcut({
    id: 'session-open', key: 'o', scope: SCOPE.GLOBAL, primary: true, alt: false,
    run: () => openFile(),
});

// ---------- Undo / redo (Cmd/Ctrl+Z, Cmd/Ctrl+Shift+Z) ----------
// Zone/silence edits only (Phase 1). The isTextEntry guard preserves the
// native undo of text and number fields; the modal scope blocks them while
// a modal is open.
registerShortcut({
    id: 'undo', key: 'z', scope: SCOPE.GLOBAL, primary: true, shift: false, alt: false,
    when: e => !isTextEntry(e.target),
    run: () => undo(),
});
registerShortcut({
    id: 'redo', key: 'z', scope: SCOPE.GLOBAL, primary: true, shift: true, alt: false,
    when: e => !isTextEntry(e.target),
    run: () => redo(),
});


// ---------- Projection mirror window ----------
// Performance mode: a display-only Tauri window that mirrors the image
// area on a second screen/projector (see mirror/window.js). The main
// window stays fully interactive and pushes its viewer state to the
// mirror through the same single points that repaint the main viewer.
const mirror = createMirror({
    synthColors, synthHighlights, synthCursors, synthCursorGrid, synthCursorMuted,
    synthEffectExcluded,
    // Play state probed from the cards' own buttons — the same source of
    // truth as anySynthPlaying — so the mirror never shows the cursor of
    // a synth that stopped (a pixel tick in flight at stop time can
    // re-register a stale cursor after the erase)
    isSynthPlaying: (sid) => {
        const el = synthElementById(sid);
        return !!el && el.querySelector('.synth-play').classList.contains('active');
    },
    getViewerState: () => ({
        gridW: viewer.gridW,
        gridH: viewer.gridH,
        processedPixels: viewer.processedPixels,
        originalPng: viewer.originalPng,
        origWidth: viewer.origWidth,
        origHeight: viewer.origHeight,
        zoom: viewer.zoom,
        zoomCenterX: viewer.zoomCenterX,
        zoomCenterY: viewer.zoomCenterY,
    }),
    onReady: updatePreviewSrc,
    onZonesModeChanged: sessionState.markDirty,
});

// Effect selector + options panel of the projection mirror. The mirror
// factory owns the effect state; user changes flow through here (and
// mark the session dirty), while the session restore calls the factory
// directly then syncs the widgets.
const effectControls = createMirrorEffectControls({
    getState: () => ({ effect: mirror.getEffect(), options: mirror.getEffectOptions() }),
    onEffectChange: (id) => {
        mirror.setEffect(id);
        mirror.pushEffect();
        sessionState.markDirty();
    },
    onOptionChange: (optionId, value) => {
        mirror.setEffectOptions({ [optionId]: value });
        mirror.pushEffect();
        sessionState.markDirty();
    },
    onSynthToggle: (sid, checked) => {
        if (checked) synthEffectExcluded.delete(sid);
        else synthEffectExcluded.add(sid);
        mirror.pushEffect();
        sessionState.markDirty();
    },
});

// A synth composition change (add, remove, reorder, id renumbering) must
// reach both surfaces: the synth toggle row is rebuilt, and the
// renumbered synth selection re-enters the mirror's effect payload
// (pushEffect deduplicates — an unchanged selection emits nothing).
appEvents.on('synth-list-changed', () => {
    effectControls.sync();
    mirror.pushEffect();
});

// The overlay and the cards emit through the bus; forward those to the
// mirror's push points (the overlay no longer depends on the mirror).
appEvents.on('cursors-changed', () => mirror.pushCursors());
appEvents.on('highlights-changed', () => mirror.pushZones());
appEvents.on('viewer-image-changed', () => mirror.pushImage());

// The viewer transform (zoom/pan) changed: repaint every overlay that
// lives in layout space. Coalesced on the next frame — a trackpad zoom
// fires a burst of wheel events.
let zoomRedrawRaf = null;
appEvents.on('viewer-zoom-changed', () => {
    if (zoomRedrawRaf !== null) return;
    zoomRedrawRaf = requestAnimationFrame(() => {
        zoomRedrawRaf = null;
        redrawAllHighlights();
        redrawAllCursors();
        if (cropState.mode) drawCropOverlay();
        else if (isTransformActive()) redrawTransformOverlay();
        mirror.pushZoom();
    });
});

// The image editor reaches the mirror routing through this hook (the
// mirror is created above).
configureImageEditor({
    isMirrorOpen: () => mirror.isOpen(),
});

// ---------- Init ----------
syncLabels();
resetHistory(); // undo baseline for the initial (empty) zone state
initLfos();     // image modulation widgets under the adjustment sliders
initHighlights(); // the synth highlight buttons' refresh triggers

// The mute rest glyph is only ever drawn on a canvas; canvas fillText
// does NOT trigger a lazy @font-face download (the Noto Music font is
// fetched only when one of its unicode-range characters appears in the
// DOM — the note-length buttons of a synth card, which don't exist
// before the first synth is created). Without this, mute marks drawn
// right after a session load would show the font's fallback (an empty
// box) until something repaints them later. Force the download at
// startup and repaint whatever was drawn with the fallback font.
document.fonts.load('16px "Noto Music"', MUTE_GLYPH)
    .then(() => redrawAllHighlights())
    .catch(err => console.error('Error while loading the Noto Music font:', err));
document.fonts.ready.then(() => redrawAllHighlights());

// ---------- Playback lead ----------
// Draws the playhead and the card's play-pattern step slightly ahead of the
// sound: the backend announces the next step (`synth-pixel-upcoming`) with its
// due instant, the scheduler paints it at `due - cursor_lead_ms` (see
// synth/cursor-lead.js). The lead is 0 (disabled) until the config arrives, so
// the display matches the tick. The scheduled draw is idempotent: it skips
// when the display already shows the announced state (the authoritative tick
// may have corrected it first). A synth renumbering re-keys the lead's
// announcement sequences, like the rest of the id-keyed state.
const cursorLead = createCursorLead({
    draw: (id, cursor, w, h, patternStep) => {
        if (patternStep !== null) markPlayPatternStep(id, patternStep);
        if (cursor === null) return;
        const grid = synthCursorGrid.get(id);
        if (synthCursors.get(id) === cursor && grid && grid.w === w && grid.h === h) return;
        drawSynthPixel(id, cursor, false, w, h);
    },
});
appEvents.on('synth-ids-renumbered', ({ order }) => {
    cursorLead.rekey(order);
    mirror.pushRenumber(order);
});
cursorLead.clock.start();

// ---------- Metronome ----------
const metronome = createMetronome({
    isPlaying: anySynthPlaying,
    updateZonesLabels: () => { updateAllSynthZonesLabels(); refreshLfoFreqLabels(); },
    // Cleanup run once the metronome goes idle: restore the highlights
    // hidden during playback and erase the leftover cursors.
    onIdle: () => {
        cursorLead.cancelAll(); // no pending draw survives the stop
        synthListBody.querySelectorAll('.synth-block').forEach(el => {
            const sid = Number(el.dataset.synthId);
            eraseSynthCursor(sid);
            const hi = synthHighlights.get(sid);
            if (hi && hi._wasVisible) {
                hi.visible = true;
                hi._wasVisible = false;
                syncEyeButton(el, true);
            }
        });
        redrawAllHighlights();
    },
});

// The synth cards reach the metronome and the image-controls lock through
// these hooks (they are created above, after the cards' own module).
configureSynthCards({
    ensureMetronomeStarted: metronome.ensureStarted,
    stopMetronomeIfIdle: metronome.stopIfIdle,
    updateImageControlsLockState,
    initSynthMenu,
});

// Scene panel: it uses the same metronome and image-lock hooks as the synth
// cards. Its grouped launch command arms every selected synth in one backend
// lock and schedules the quantized stop of the others.
initScenes({
    ensureMetronomeStarted: metronome.ensureStarted,
    stopMetronomeIfIdle: metronome.stopIfIdle,
    updateImageControlsLockState,
});

// Mouse-wheel / trackpad stepper for hovered numeric inputs (BPM,
// sliders, synth volume), plus the notch classifier it shares with the
// synth volume wheel: see audio/stepper.js.
installInputStepper();

// ---------- Time signature (global accent frame) ----------
// Changing it rebuilds every card's accent grid (one slot per beat unit)
// and the metronome's circular beat indicator (one dot per beat).
const timeSignature = createTimeSignature({
    onSignatureChange: (sig) => {
        refreshAccentGrids();
        metronome.setBeatsPerBar(Number(String(sig).split('/')[0]));
    },
});

// ---------- Launch quantization (global engine setting) ----------
// Off | Beat | Bar: when a started synth plays its first pixel. Owned by the
// backend (engine state, saved with the session); the control only reflects
// it. Read at startup and restored with the session on load.
const launchQuantize = createLaunchQuantize();
invoke('get_launch_quantize')
    .then(mode => launchQuantize.hydrate(mode))
    .catch(err => console.error('Error in get_launch_quantize:', err));

// Programs learned from the MIDI input (Program Change / Bank Select
// turned on the instruments): update the map and every synth concerned.
window.__TAURI__.event.listen('midi-program', (event) => {
    const { port, channel, program } = event.payload;
    programMap.set(programKey(port, channel), program);
    refreshProgramDisplays(port, channel);
}).catch(err => console.error('Error in midi-program listener:', err));

// A MIDI device was plugged in or unplugged while the app runs: re-list the
// output ports in every synth card.
window.__TAURI__.event.listen('midi-ports-changed', () => {
    refreshMidiPortSelects();
}).catch(err => console.error('Error in midi-ports-changed listener:', err));

// Hydrate the programs already learned before this page was ready
invoke('get_known_programs').then(entries => {
    entries.forEach(({ port, channel, program }) => {
        programMap.set(programKey(port, channel), program);
    });
}).catch(err => console.error('Error in get_known_programs:', err));

// ==========================================
// Synthesizers
// ==========================================
const addSynthBtn   = document.querySelector('#add-synth-btn');
const playAllBtn    = document.querySelector('#play-all-btn');
const synthListBody = document.querySelector('.synth-list-body');
const synthTabs     = document.querySelector('.synth-tabs');
const synthDevices  = document.querySelector('.synth-devices-wrapper');
const placeholder   = synthListBody.querySelector('.placeholder-text');

// Initial state of the play-all button: icon and label ship empty in the
// markup, this fills them for the current locale
syncPlayAllButton();

// be armed at a time; the arming auto-expires after the delay below.

addSynthBtn.addEventListener('click', async () => {
    try {
        // A tool armed on an existing synth (zone picking, pending removal)
        // must not survive the creation of a new element — it could then act
        // on the wrong card by accident.
        cancelTransientTools();
        const synth = await invoke('add_synth');
        sessionState.markDirty();
        placeholder.classList.add('hidden');
        const el = createSynthElement(synth.id, synth);
        synthDevices.appendChild(el);
        // The composition changed: the effect panel's synth row and the
        // mirror's selection follow (the renumbering below is a no-op
        // when appending, so it does not emit by itself)
        appEvents.emit('synth-list-changed');
        // A new synth is a structural change: start a fresh undo baseline
        resetHistory();
        // Expand the newly created card (new synths stack at the end of
        // the list, potentially below the fold) and collapse the previous
        setActiveSynth(synth.id);
    } catch (err) {
        console.error('Error while adding the synthesizer:', err);
        alert(translateError(err)); // or a more discreet display like a toast/error message in the UI
    }
});

// ---------- Start/stop all synthesizers ----------
playAllBtn.addEventListener('click', async () => {
    const blocks = Array.from(synthListBody.querySelectorAll('.synth-block'));
    if (blocks.length === 0) return;
    // An armed synth counts as started: it must not be re-started (which
    // would just re-arm it), and the button offers stop-all once every
    // synth is playing or armed.
    const isPlaying = el => {
        const btn = el.querySelector('.synth-play');
        return btn.classList.contains('active') || btn.classList.contains('armed');
    };
    const playing = blocks.filter(isPlaying);

    if (playing.length === blocks.length) {
        // Every synth is running: the button is the stop-all affordance (red)
        for (const el of playing) {
            await stopSynthPlayback(Number(el.dataset.synthId), el);
        }
    } else {
        // Idle or partial: start every synth that is not running yet, all at
        // once so they launch on the same tick (green starts them all,
        // orange finishes the set)
        const toStart = blocks
            .filter(el => !isPlaying(el))
            .map(el => Number(el.dataset.synthId));
        await startSynthsPlayback(toStart);
    }
    syncPlayAllButton();
});

// Kill switch: stop every synthesizer and cut all sounding notes
const panicBtn = document.querySelector('#panic-btn');
panicBtn.addEventListener('click', async () => {
    // Whatever happens, the UI ends up stopped: a kill switch must never
    // leave a card shown as playing
    cursorLead.cancelAll();
    await invoke('panic_all').catch(err => console.error('Error in panic_all:', err));
    synthListBody.querySelectorAll('.synth-block').forEach(el => {
        setSynthPlaying(Number(el.dataset.synthId), false);
        setSynthControlsLocked(el, false);
    });
    syncPlayAllButton();
    await metronome.stopIfIdle();
    updateImageControlsLockState();
});

// Backend-driven playback state of a synth: "playing" (red), "armed"
// (blinking, waiting for its launch boundary) or "stopped". The UI only
// reflects it — the launch timing itself is decided in Rust.
window.__TAURI__.event.listen('synth-state', (event) => {
    const { id, state } = event.payload;
    setSynthState(id, state);
    const el = synthElementById(id);
    if (el) setSynthControlsLocked(el, state !== 'stopped');
    syncPlayAllButton();
    updateImageControlsLockState();
}).catch(err => console.error('Error in synth-state listener:', err));

// A numerator change remaps the play patterns on the backend (source of
// truth): redraw the affected cards from the event payload.
window.__TAURI__.event.listen('synth-play-pattern', (event) => {
    const { id, pattern } = event.payload;
    const el = synthElementById(id);
    if (!el) return;
    applyPlayPattern(el, pattern);
}).catch(err => console.error('Error in synth-play-pattern listener:', err));

// The halo follows every pattern step, rests included: a played step carries
// its index in `synth-pixel-tick`, a rest announces it through this event.
window.__TAURI__.event.listen('synth-play-pattern-step', (event) => {
    const { id, step } = event.payload;
    markPlayPatternStep(id, step);
}).catch(err => console.error('Error in synth-play-pattern-step listener:', err));

// Automatic stop at the end of the sequence (non-loop mode)
window.__TAURI__.event.listen('synth-stopped', async (event) => {
    const { id } = event.payload;
    cursorLead.cancel(id); // drop any pending announcement for this synth
    const el = synthElementById(id);
    if (!el) return;
    setSynthPlaying(id, false);
    eraseSynthCursor(id);
    clearPlayPatternStep(id);
    syncPlayAllButton();
    await metronome.stopIfIdle();
    // Unlock this synth's controls
    setSynthControlsLocked(el, false);
    updateImageControlsLockState();
}).catch(err => console.error('Error in synth-stopped listener:', err));

// Receiving pixel ticks, one per synth
window.__TAURI__.event.listen('synth-pixel-tick', (event) => {
    const { id, cursor, w, h, r, g, b, velocity, muted, mode, note, voices, pattern_step } = event.payload;
    const el = synthElementById(id);
    if (!el) return;

    // Play pattern: the tick carries the step that just played (only played
    // steps are announced). A rest moves the pattern index without a tick,
    // exactly like the image playhead, which stays on its pixel.
    if (Number.isInteger(pattern_step)) markPlayPatternStep(id, pattern_step);

    // The tick carries the grid its cursor was computed on: during a
    // live column-count change, ticks emitted after the backend swap can
    // arrive before the change's response — adopt the new dimensions
    // right away so the playhead is drawn at the right cell (the painted
    // image catches up when the response lands)
    const tickW = Number.isFinite(w) ? w : viewer.gridW;
    const tickH = Number.isFinite(h) ? h : viewer.gridH;
    if (tickW !== viewer.gridW || tickH !== viewer.gridH) {
        viewer.gridW = tickW;
        viewer.gridH = tickH;
    }

    const rgbStr = `rgb(${r ?? '-'}, ${g ?? '-'}, ${b ?? '-'})`;
    const tslStr = rgbToTslStr(r, g, b);
    let noteInfo;

    if (mode === 'polyphonic' && Array.isArray(voices)) {
        const labels = ['R', 'G', 'B'];
        noteInfo = voices.map((v, i) => {
            if (!v.enabled) return t('synth.voiceOff', { channel: labels[i] });
            const name = midiNoteToNameHtml(v.note);
            return v.muted
                ? t('synth.voiceMuted', { channel: labels[i], note: name })
                : `${labels[i]}:${name}`;
        }).join('  ');
    } else {
        const noteName = midiNoteToNameHtml(note);
        noteInfo = t('synth.noteLabel', { note: noteName }) + (muted ? t('synth.noteMuted') : '');
    }

    const pixelInfoEl = el.querySelector('.synth-pixel-info');
    // innerHTML: the note names carry a sized-down <span> for their octave.
    // Nothing here comes from user input (numbers + generated note names).
    pixelInfoEl.innerHTML = t('synth.pixelInfo', { cursor, rgb: rgbStr, tsl: tslStr, noteInfo, velocity: velocity ?? '-' });
    pixelInfoEl.dataset.hasTick = '1';

    // The tick is authoritative: it supersedes any pending announcement for
    // this synth and corrects the display when the shown pixel differs from
    // the played one (live edit, lost announcement, muted-flag change). When
    // the lead already painted the exact pixel, the redraw is skipped.
    cursorLead.cancel(id);
    const shownGrid = synthCursorGrid.get(id);
    const alreadyShown = synthCursors.get(id) === cursor
        && synthCursorMuted.get(id) === !!muted
        && shownGrid && shownGrid.w === tickW && shownGrid.h === tickH;
    if (!alreadyShown) drawSynthPixel(id, cursor, muted, tickW, tickH);
}).catch(err => console.error('Error in synth-pixel-tick listener:', err));

// ---------- LFO visibility ----------
// The image LFOs stop rendering when the window cannot be seen and nothing
// plays (see core/visibility.js and image/lfo.js): the sound never depends on
// the window state, so minimizing or hiding the app during a performance
// leaves the modulation running untouched.
const viewerVisibility = createVisibilityWatcher({ onChange: () => refreshLoopState() });
viewerVisibility.start();
configureLfo({
    isWindowHidden: () => viewerVisibility.isHidden(),
    isWindowFocused: () => viewerVisibility.isFocused(),
    isTransportActive: () => anySynthPlaying(),
    // Hidden or unfocused with the transport running: WebKit may suspend the
    // frame clock, so the backend takes over as the LFO clock (see
    // src-tauri/src/heartbeat.rs).
    setHeartbeat: (enabled) => invoke('set_lfo_heartbeat', { enabled })
        .catch(err => console.error('Error in set_lfo_heartbeat:', err)),
});
appEvents.on('play-state-changed', () => refreshLoopState());

// ---------- Crash recovery ----------
// Reports the frontend-owned half of the session (sliders, colors, LFOs,
// scenes, projection effect, current file) so a reloaded page can rebuild the
// whole UI from the live engine state — see session/recovery.js and
// src-tauri/src/recovery.rs. The bus listeners register only now: the restore
// below must not report its own half-built DOM.
recoveryReporter = createRecoveryReporter({
    buildUi: buildSessionUi,
    getPath: () => sessionState.getPath(),
    getDocumentName: () => sessionState.getDocumentName(),
    isDirty: () => sessionState.isDirty(),
    isMirrorOpen: () => mirror.isOpen(),
});
appEvents.on('session-dirty', () => recoveryReporter.schedule());
appEvents.on('synth-list-changed', () => recoveryReporter.schedule());
// The page going away (window closed, document replaced by a native close)
// is the last chance to report a pending change.
window.addEventListener('pagehide', () => recoveryReporter.flush());
document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') recoveryReporter.flush();
});

// A projection window left on screen by the previous page has no event source
// any more: close it (its effect and zones state ride with the session, for a
// later opening).
await mirror.closeStray();

// A live session at boot means this page is coming back from a reload: a
// fresh process has no snapshot, so the backend only holds one when this very
// process already ran a page. Reattach to it instead of showing an empty
// window — the engine (image, synths, transport) never stopped.
try {
    const live = await invoke('get_live_session');
    if (live) await restoreLiveSession(live);
} catch (err) {
    console.error('Error while restoring the live session:', err);
}
// Seed the snapshot for the document in place (a fresh boot has nothing the
// backend can restore, which it ignores until an image is loaded).
recoveryReporter.schedule();
await recoveryReporter.flush();

// Quickstart guide: opened on the first launch and after every update (the
// config stores the dismissed version), and at any time from the footer
// button. Wired last so the whole UI exists when the modal opens, and after
// the restore so it opens on top of the restored document.
initQuickstart({ config: configPromise });

