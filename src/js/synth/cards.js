// Synth cards, playback and tabs: creation and configuration of a synth
// card, the velocity range controls, the play/stop handling,
// the tab drag & drop and the removal confirmation. The metronome and the
// image-controls lock are reached through hooks injected by main.js.

import { t, applyTranslations } from '../core/i18n.js';
import { getTemplate } from '../core/templates.js';
import { NOTE_NAMES, playAllStatus, mutedVolume, parseTempoRatio, tempoRatioOption, midiNoteName } from '../core/utils.js';
import { rectZone, zonesFromMask, zonesPixelCount } from '../core/geometry.js';
import { createMask, rasterizeZones } from './cell-mask.js';
import { viewer } from '../core/state.js';
import {
    synthNames, synthDisplayNumbers, synthColors, synthHighlights,
    synthCursors, synthCursorGrid, synthCursorMuted, synthEffectExcluded,
    removeSynthFromRegistry,
} from '../core/state.js';
import { appEvents } from '../core/state.js';
import { synthElementById } from './model.js';
import { applyScaleSelection, selectedScaleDef, applyNoteRangeTitles, getSynthColors } from './model.js';
import { updateZonesLabel, cycleZonesDisplayMode } from './model.js';
import { synthDisplayName, setPlayButtonState, setSynthPlaying } from './model.js';
import { applySynthInfoCollapsed, toggleSynthInfoCollapsed, updateNoteRangeInfo, hueSectors, linearRangeSegments, linearOctaveMarks, getNoteRangeBounds } from './model.js';
import { isWheelNotch, getTrackpadThreshold } from '../audio/stepper.js';
import { attachVerticalDrag } from '../core/drag-value.js';
import { sendProgramSelection, updateProgramDisplay } from './model.js';
import {
    eraseSynthCursor, drawRangeHighlight, clearRangeHighlight, redrawAllHighlights,
    drawChannelOverlay, hideChannelOverlay,
} from './selection.js';
import {
    sendSynthZones, sendSynthMuteZones, sendSynthNoteRanges, sendSynthNoteLengths,
    clipMuteZonesToSelection,
} from './selection.js';
import {
    normalizePattern, withEnabled, canAddSection, canRemoveSection, toggleStep,
} from './play-pattern.js';
import {
    normalizeLengths, effectiveLengths, clickLength, patternDisablesControls,
    resolvePatternLength, isNoteLength,
} from './note-lengths.js';
import {
    wireHighlightButton, onSynthActivated, onSynthRemoved, rekeyHighlights,
    invalidateHighlight, refreshHighlightState,
} from './highlight.js';
import { startZonePicking, cancelZonePicking, setWandAdjacent, isZoneMode, isZonePickingId, remapZonePickIds } from './selection.js';
import { toggleGridNoteInfo, cancelGridNoteInfo, gridNoteState } from './selection.js';
import { resetHistory } from './history.js';
import {
    registerLfoTarget, unregisterLfoTarget, renameLfoTarget,
    attachLfoAssignButton, lfoSynthHueKey, lfoSynthVolumeKey, isLfoDriving,
} from '../image/lfo.js';

// Deferred so importing this module does not touch the Tauri globals.
const invoke = (...args) => window.__TAURI__.core.invoke(...args);

// Cross-domain hooks injected by main.js at startup.
let hooks = {
    ensureMetronomeStarted: async () => {},
    stopMetronomeIfIdle: async () => {},
    updateImageControlsLockState: () => {},
    initSynthMenu: () => {},
};
export function configureSynthCards(injected) {
    hooks = { ...hooks, ...injected };
}

const synthDevices = document.querySelector('.synth-devices-wrapper');
const synthListBody = document.querySelector('.synth-list-body');
const synthTabs = document.querySelector('.synth-tabs');
const placeholder = document.querySelector('.synth-list-body .placeholder-text');
const playAllBtn = document.querySelector('#play-all-btn');

// One delegated listener closes every color picker whose card the click left:
// a picker belongs to its card (clicking elsewhere in the card keeps it open,
// like the disc's own toggle expects), so the per-card variant is a single
// document-level listener instead of one per synth — cards come and go on
// every removal and session load. The disc's own handler stops propagation,
// so opening a picker never closes it in the same click.
document.addEventListener('click', (e) => {
    document.querySelectorAll('.synth-color-picker').forEach(picker => {
        const card = picker.closest('.synth-block');
        if (!card || !card.contains(e.target)) picker.classList.add('hidden');
    });
});

// Color tolerance of the magic-wand selection tool (1–255): one value shared
// by every card's field, because it is a property of the tool, not of a synth.
// It is saved with the session; editing any card's field mirrors the others.
const WAND_TOLERANCE_DEFAULT = 32;
let wandTolerance = WAND_TOLERANCE_DEFAULT;

function clampWandTolerance(value) {
    const n = Math.round(Number(value));
    return Number.isFinite(n) ? Math.min(255, Math.max(1, n)) : WAND_TOLERANCE_DEFAULT;
}

export const getWandTolerance = () => wandTolerance;

/// Sets the shared tolerance (clamped) and reflects it on every card's field.
/// Returns the value actually applied.
export function setWandTolerance(value) {
    wandTolerance = clampWandTolerance(value);
    synthListBody.querySelectorAll('.magic-wand-tolerance').forEach(input => {
        if (Number(input.value) !== wandTolerance) input.value = String(wandTolerance);
    });
    return wandTolerance;
}

// Accordion state: exactly one synth card is expanded (.active) at a time,
// the others collapse to a thin title bar. The active synth's id is kept
// here so it survives tab drags and id renumbering.
let activeSynthId = null;

// Measure accent: the four discrete levels of the backend's AccentLevel
// enum, cycled by clicking a step. One step per beat unit of the global
// time signature; the grid is rebuilt whenever the signature changes.
const ACCENT_LEVELS = ['off', 'strong', 'normal', 'weak'];

// Number of accent slots of the current global time signature: its
// numerator (capped at 16).
function accentSlotCount() {
    const raw = document.querySelector('#time-signature-numerator')?.value;
    const numerator = Number.parseInt(String(raw ?? ''), 10);
    return Number.isFinite(numerator) && numerator > 0 ? Math.min(numerator, 16) : 4;
}

// The accent pattern stored on a card, padded to the backend's 16 slots.
function accentPattern(el) {
    const stored = Array.isArray(el._accentPattern) ? el._accentPattern : [];
    return Array.from({ length: 16 }, (_, i) =>
        ACCENT_LEVELS.includes(stored[i]) ? stored[i] : 'off');
}

// Rebuilds a card's accent grid for the current signature, keeping the
// stored pattern. Called at creation and when the signature changes.
function renderAccentGrid(el) {
    const container = el.querySelector('.synth-accent-steps');
    if (!container) return;
    const pattern = accentPattern(el);
    const buttons = Array.from({ length: accentSlotCount() }, (_, i) => {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = `accent-step level-${pattern[i]}`;
        btn.dataset.slot = String(i);
        // Kept as data-i18n hooks so a locale change retranslates them
        btn.dataset.i18nTitle = 'synth.accentStep';
        btn.dataset.i18nAriaLabel = 'synth.accentStep';
        btn.title = t('synth.accentStep');
        btn.setAttribute('aria-label', t('synth.accentStep'));
        return btn;
    });
    container.replaceChildren(...buttons);
}

// Re-renders every card's accent grid: the global time signature changed,
// so the number of slots (one per beat unit) did too.
export function refreshAccentGrids() {
    synthListBody.querySelectorAll('.synth-block').forEach(renderAccentGrid);
}

// Numerator of the global time signature, used by the play pattern's N-step
// sections (same source as the accent grid's slot count).
function playPatternNumerator() {
    return accentSlotCount();
}

// Re-renders a card's play-pattern grid: only the steps of the current
// length are shown, the section ends get a visual gap, and the add/remove
// actions are disabled (with their contextual help) at their limits.
function renderPlayPattern(el) {
    const n = playPatternNumerator();
    const pattern = normalizePattern(el._playPattern, n);
    el._playPattern = pattern;
    const length = pattern.steps.length;

    el.querySelectorAll('.play-pattern-step').forEach((btn, i) => {
        const inRange = i < length;
        btn.classList.toggle('hidden', !inRange);
        btn.classList.toggle('active', inRange && pattern.steps[i]);
        btn.classList.toggle('section-end', inRange && (i + 1) % n === 0 && i + 1 < length && n < length);
    });

    const addBtn = el.querySelector('.synth-play-pattern-add');
    const removeBtn = el.querySelector('.synth-play-pattern-remove');
    addBtn.disabled = !canAddSection(pattern, n);
    removeBtn.disabled = !canRemoveSection(pattern, n);
    for (const [btn, key] of [
        [addBtn, addBtn.disabled ? 'synth.playPatternAddLimit' : 'synth.playPatternSectionAdd'],
        [removeBtn, removeBtn.disabled ? 'synth.playPatternMinSection' : 'synth.playPatternSectionRemove'],
    ]) {
        btn.dataset.i18nTitle = key;
        btn.title = t(key);
        btn.setAttribute('aria-label', t(key));
    }
}

// Reflects a play pattern (backend state, session restore or copy) on its
// card: the toggle button, the grid's visibility and its steps. `pattern`
// is normalized against the current numerator before being displayed.
export function applyPlayPattern(el, pattern) {
    const normalized = normalizePattern(pattern, playPatternNumerator());
    el._playPattern = normalized;
    const on = normalized.enabled;
    el.classList.toggle('play-pattern-on', on);
    // The card keeps .play-pattern-on as its own state marker (read by the
    // step highlight and the toggle handler); the section itself follows the
    // shared .hidden convention like every other collapsible block.
    el.querySelector('.synth-play-pattern-section')?.classList.toggle('hidden', !on);
    const toggle = el.querySelector('.synth-play-pattern');
    if (toggle) {
        toggle.classList.toggle('active', on);
        toggle.setAttribute('aria-pressed', String(on));
    }
    renderPlayPattern(el);
    if (!on) clearPlayPatternStep(el.dataset.synthId);
    // The note lengths follow the mode: the pattern's single step length while
    // it drives the reading, the normal set otherwise (and the legato/inversion
    // controls enabled or disabled with it). Called on every path that
    // reflects a pattern: backend state, session restore, copy, signature
    // remap and the card's own toggle.
    renderNoteLengthState(el);
    // Each rest still occupies one step, so the pattern lengthens the reading
    // of the zones: refresh the card's duration. Skipped while the card is
    // still being built (not connected yet) — the creation path sets the
    // label once the zones are known.
    if (el.isConnected) updateZonesLabel(Number(el.dataset.synthId));
    // The rhythm highlight maps the pixel durations, which the pattern no
    // longer drives: it is dropped if it was on (a no-op otherwise).
    refreshHighlightState(el);
}

// Highlights the pattern step just played (the backend sends its index in
// `synth-pixel-tick`; only played steps are announced, exactly like the
// image playhead which does not move on a rest).
export function markPlayPatternStep(id, step) {
    const el = synthElementById(Number(id));
    if (!el || !el.classList.contains('play-pattern-on')) return;
    const index = Number(step);
    if (!Number.isInteger(index)) return;
    el.querySelectorAll('.play-pattern-step').forEach((btn, i) => {
        btn.classList.toggle('current', i === index);
    });
}

// Removes the current-step highlight (stop, disable, session change).
export function clearPlayPatternStep(id) {
    const el = synthElementById(Number(id));
    if (!el) return;
    el.querySelectorAll('.play-pattern-step').forEach(btn => btn.classList.remove('current'));
}

// Brief red flash on a step whose unchecking was refused (the pattern must
// keep at least one checked step), with the rule as contextual help.
function flashPlayPatternStep(btn) {
    btn.classList.remove('refused');
    void btn.offsetWidth; // restart the CSS animation
    btn.classList.add('refused');
    const previous = btn.title;
    const previousKey = btn.dataset.i18nTitle;
    btn.dataset.i18nTitle = 'synth.playPatternMinStep';
    btn.title = t('synth.playPatternMinStep');
    clearTimeout(btn._refuseTimer);
    btn._refuseTimer = setTimeout(() => {
        btn.classList.remove('refused');
        btn.title = previous;
        if (previousKey) btn.dataset.i18nTitle = previousKey;
    }, 1200);
}

// Expands one synth card and collapses the others; the paired tab follows.
// Any transient tool, menu or color picker is closed so it cannot outlive
// the context switch, then the card is scrolled into view.
export function setActiveSynth(id) {
    const targetId = Number(id);
    if (!synthElementById(targetId)) return;
    activeSynthId = targetId;
    document.querySelectorAll('.synth-block').forEach(block => {
        block.classList.toggle('active', Number(block.dataset.synthId) === targetId);
    });
    document.querySelectorAll('.synth-tab').forEach(tab => {
        tab.classList.toggle('active', Number(tab.dataset.synthId) === targetId);
    });
    document.querySelectorAll('.synth-menu').forEach(m => m.classList.add('hidden'));
    document.querySelectorAll('.synth-color-picker').forEach(p => p.classList.add('hidden'));
    // Only the expanded card may carry a highlight: every other synth's
    // button goes back to Off with the context switch.
    onSynthActivated(targetId);
    cancelTransientTools();
    // The hue ruler's octave names are fitted against the laid-out width: a
    // collapsed card has none, so the ruler built while it was folded is
    // judged again once it is expanded.
    const el = synthElementById(targetId);
    updateHueRuler(el);
    scrollSynthCardIntoView(el);
}

// Drops the accordion state (no expanded card), used while rebuilding the
// synth list on a session load.
export function clearActiveSynth() {
    activeSynthId = null;
}

// Options of the reading-direction select of a synth: an arrow glyph per
// direction (locale-independent), the localized names live in the option
// titles.
const READING_DIRECTIONS = [
    { value: 'leftToRight', glyph: '→' },
    { value: 'rightToLeft', glyph: '←' },
    { value: 'topToBottom', glyph: '↓' },
    { value: 'bottomToTop', glyph: '↑' },
    { value: 'spiral', glyph: '↻' },
    { value: 'spiralReverse', glyph: '↺' },
];
const readingDirectionOptions = READING_DIRECTIONS.map(d =>
    `<option value="${d.value}" data-i18n-title="synth.readingDirection.${d.value}">${d.glyph}</option>`
).join('');

// Reflects the synth's channel volume on its tab: the bottom bar's scale
// follows the volume, expressed as a 0–1 ratio of the MIDI range 0–127 (see
// .synth-tab-volume-bar: the bar is scaled with a transform, not resized).
function setTabVolumeBar(tab, volume) {
    const v = Math.max(0, Math.min(127, volume));
    tab?.style.setProperty('--synth-volume', (v / 127).toFixed(4));
}

// Reflects the monophonic/polyphonic mode on a card: the segmented buttons,
// the mode-specific panel, and the monophonic-only settings (hue shift).
function setSynthMode(el, mode) {
    const poly = mode === 'polyphonic';
    el.querySelectorAll('.synth-mode-btn').forEach(b => {
        b.classList.toggle('active', b.dataset.mode === (poly ? 'polyphonic' : 'monophonic'));
    });
    el.querySelector('.synth-mode-panel-mono').classList.toggle('hidden', poly);
    el.querySelector('.synth-mode-panel-poly').classList.toggle('hidden', !poly);
    el.querySelectorAll('.synth-mono-only').forEach(node => node.classList.toggle('hidden', poly));
    el.querySelectorAll('.synth-poly-only').forEach(node => node.classList.toggle('hidden', !poly));
}

// Legato only applies with the sustain on (pizzicato plucks each note): the
// legato button is greyed out (kept clickable, value preserved) while the
// sustain is off.
function syncLegatoAvailability(el) {
    const sustainOn = el.querySelector('.synth-note-sustain').classList.contains('active');
    el.querySelector('.synth-note-legato').classList.toggle('inactive', !sustainOn);
}

// Reflects the note-length state on the card — the single place that writes
// the buttons and the two controls the play pattern makes inert. The card
// carries the two states explicitly (el._normalLengths / el._patternLength,
// see synth/note-lengths.js); the DOM is only their reflection, and it shows
// the state of the mode the synth is in, never a trace of the other one:
// - normal mode: the enabled set, like before;
// - play pattern on: only the step length is selected (the normal set is kept
//   aside and restored as it was when the pattern goes off).
// The legato tie and the brightness → length inversion are disabled (greyed
// out, unclickable, `disabled` + `aria-disabled`, with the rule as contextual
// help) while the pattern drives the reading: every step shares one length,
// so the tie has nothing to distinguish and the mapping nothing to reverse.
// Their stored values are untouched.
function renderNoteLengthState(el) {
    const patternOn = el.classList.contains('play-pattern-on');
    const normal = normalizeLengths(el._normalLengths);
    el._normalLengths = normal;
    const selected = new Set(effectiveLengths(normal, el._patternLength, patternOn));
    el.querySelectorAll('.note-length-btn').forEach(btn => {
        const active = selected.has(btn.dataset.length);
        btn.classList.toggle('active', active);
        btn.setAttribute('aria-pressed', String(active));
    });

    const inert = patternDisablesControls(patternOn);
    for (const [btn, baseKey, disabledKey, disabled] of [
        [el.querySelector('.synth-note-legato'), 'synth.noteLegato', 'synth.noteLegatoPattern', inert.legato],
        [el.querySelector('.synth-reverse-note-length'), 'synth.reverseNoteLength', 'synth.reverseNoteLengthPattern', inert.reverse],
    ]) {
        if (!btn) continue;
        btn.disabled = disabled;
        btn.setAttribute('aria-disabled', String(disabled));
        // Kept as a data-i18n hook so a locale change retranslates whichever
        // text is current (the same pattern as the pattern's section buttons).
        const key = disabled ? disabledKey : baseKey;
        btn.dataset.i18nTitle = key;
        btn.dataset.i18nAriaLabel = key;
        btn.title = t(key);
        btn.setAttribute('aria-label', t(key));
    }
    syncLegatoAvailability(el);
}

// Monophonic hue-to-note mappings, in the control's order.
const NOTE_MAPPINGS = ['linear', 'sectors_ascending', 'sectors_descending'];

// Reflects the monophonic mapping on its three-way segmented control.
function setNoteMapping(el, mapping) {
    const value = NOTE_MAPPINGS.includes(mapping) ? mapping : 'linear';
    el.querySelectorAll('.synth-note-mapping-btn').forEach(btn => {
        const active = btn.dataset.mapping === value;
        btn.classList.toggle('active', active);
        btn.setAttribute('aria-pressed', String(active));
    });
}

// Draws the ruler under the hue-shift slider. Sector mapping: one separator
// per boundary and the pitch class of each sector, in scale order (the tonic
// first). Linear mapping: one segment per selected note range, its width
// proportional to the range's number of notes, with the low note value at its
// left edge and the high note value at its right edge, plus a division and
// the low note of each octave the range contains.
// The gradient is anchored on the slider's thumb (--hue-rot), so a track
// position x represents the shifted hue x*360: both rulers stay in place and
// the colours slide underneath when the shift moves.
export function updateHueRuler(el) {
    const overlay = el.querySelector('.hue-ruler');
    if (!overlay) return;
    const mapping = el.querySelector('.synth-note-mapping-btn.active')?.dataset.mapping || 'linear';
    const marks = [];

    if (mapping === 'linear') {
        const toggles = ['bass', 'medium', 'treble'].map(kind =>
            el.querySelector(`.synth-mode-panel-mono .synth-${kind}`).classList.contains('active'));
        const segments = linearRangeSegments(getNoteRangeBounds(), toggles);
        segments.forEach(segment => {
            const block = document.createElement('span');
            block.className = 'hue-range-segment';
            block.style.left = `${segment.start * 100}%`;
            block.style.width = `${(segment.end - segment.start) * 100}%`;
            const low = midiNoteName(segment.lo);
            const high = midiNoteName(segment.hi);
            block.title = low === high ? low : `${low}–${high}`;

            if (low === high) {
                const label = document.createElement('span');
                label.className = 'hue-range-label hue-range-label-single';
                label.textContent = low;
                block.appendChild(label);
            } else {
                const lowLabel = document.createElement('span');
                lowLabel.className = 'hue-range-label hue-range-label-low';
                lowLabel.textContent = low;
                block.appendChild(lowLabel);
                const highLabel = document.createElement('span');
                highLabel.className = 'hue-range-label hue-range-label-high';
                highLabel.textContent = high;
                block.appendChild(highLabel);
            }
            marks.push(block);
        });
        // A division per octave: the C starting each octave inside a range,
        // named like the range's own bounds and drawn over the blocks' bars.
        const octaveLabels = [];
        linearOctaveMarks(segments).forEach(({ note, position }) => {
            const left = `${position * 100}%`;
            const tick = document.createElement('span');
            tick.className = 'hue-range-tick';
            tick.style.left = left;
            const label = document.createElement('span');
            label.className = 'hue-range-label hue-range-label-octave';
            label.style.left = left;
            label.textContent = midiNoteName(note);
            octaveLabels.push(label);
            marks.push(tick, label);
        });
        overlay.replaceChildren(...marks);
        // Shown before fitting: a ruler left hidden by the sector mode has no
        // layout to measure.
        overlay.classList.remove('hidden');
        fitOctaveLabels(overlay, octaveLabels);
        // A card is built detached (session restore, new synth): nothing to
        // measure yet, judge again once it has been attached and laid out.
        requestAnimationFrame(() => fitOctaveLabels(overlay, octaveLabels));
        return;
    }

    const scale = selectedScaleDef(el.querySelector('.synth-scale'));
    const root = Number(el.querySelector('.synth-scale-root')?.value) || 0;
    const sectors = hueSectors(scale?.notes || [], root);
    const position = angle => (((angle % 360) + 360) % 360) / 360 * 100;

    sectors.forEach((sector, i) => {
        if (i > 0) {
            const tick = document.createElement('span');
            tick.className = 'hue-sector-tick';
            tick.style.left = `${position(sector.start)}%`;
            marks.push(tick);
        }
        const name = NOTE_NAMES[sector.pitchClass] || '';
        const label = document.createElement('span');
        label.className = 'hue-sector-label';
        label.style.left = `${position((sector.start + sector.end) / 2)}%`;
        label.textContent = name;
        label.title = name;
        marks.push(label);
    });
    overlay.replaceChildren(...marks);
    overlay.classList.toggle('hidden', sectors.length === 0);
}

// Hides the octave names that would sit on a range's own bound labels: the
// bounds delimit the mapping, they win. Only the name goes — the division's
// tick stays, a 1px line cannot obscure a name, so a cramped range keeps its
// edge labels and the octave boundary keeps its mark. Measured rather than
// guessed: the label widths depend on the font, the track width on the
// window. Nothing is judged while the card is collapsed (the accordion hides
// the body, so every rect is empty): the ruler is fitted again when the card
// is expanded (setActiveSynth) or the window resized.
function fitOctaveLabels(overlay, labels) {
    if (labels.length === 0 || overlay.getBoundingClientRect().width === 0) return;
    const edges = Array.from(overlay.querySelectorAll(
        '.hue-range-label-low, .hue-range-label-high, .hue-range-label-single'
    )).map(edge => edge.getBoundingClientRect());
    // getBoundingClientRect already applies the labels' translateX(-50%), so
    // the boxes compared here are the ones the eye sees.
    labels.forEach(label => {
        const box = label.getBoundingClientRect();
        const clash = edges.some(edge =>
            box.left < edge.right && box.right > edge.left
            && box.top < edge.bottom && box.bottom > edge.top);
        if (clash) label.classList.add('hidden');
    });
}

// A window resize changes the track width without rebuilding the ruler, so a
// pending fit is re-judged one frame later (resizes fire in bursts).
let hueRulerResizeRaf = 0;
window.addEventListener('resize', () => {
    if (hueRulerResizeRaf) return;
    hueRulerResizeRaf = requestAnimationFrame(() => {
        hueRulerResizeRaf = 0;
        const el = synthListBody.querySelector('.synth-block.active');
        if (el) updateHueRuler(el);
    });
});

// Reflects a newly created synth's backend state (built from the
// default-synth template) into its UI. No backend calls needed: the state
// is already applied server-side.
export function applySynthConfig(el, cfg) {
    // Tempo
    el.querySelector('.synth-tempo').value = tempoRatioOption(cfg.tempo_ratio);
    // Note offset (percent of the synth's own step, 0–50 by steps of 5)
    const noteOffset = Number.isFinite(cfg.note_offset)
        ? Math.min(50, Math.max(0, Math.round(cfg.note_offset / 5) * 5))
        : 0;
    el.querySelector('.synth-note-offset').value = String(noteOffset);
    // MIDI channel
    el.querySelector('.synth-channel').value = String(cfg.channel);
    // Mode (monophonic / polyphonic)
    setSynthMode(el, cfg.mode === 'polyphonic' ? 'polyphonic' : 'monophonic');
    // Loop / back-and-forth (mutually exclusive)
    el.querySelector('.synth-loop-btn').classList.toggle('active', !!cfg.loop_enabled && !cfg.back_and_forth);
    el.querySelector('.synth-back-n-forth-btn').classList.toggle('active', !!cfg.back_and_forth);
    // Reading direction
    el.querySelector('.synth-reading-direction').value = cfg.reading_direction || 'leftToRight';
    // Sorted reading
    el.querySelector('.synth-sort-btn').classList.toggle('active', !!cfg.sorted_reading);
    // Velocity range
    el.querySelector('.velocity-min').value = cfg.velocity_min;
    el.querySelector('.velocity-max').value = cfg.velocity_max;
    el.querySelector('.velocity-min-val').textContent = cfg.velocity_min;
    el.querySelector('.velocity-max-val').textContent = cfg.velocity_max;
    el.querySelector('.synth-relative-velocity-range')
        .classList.toggle('active', !!cfg.velocity_relative);
    // Channel volume (raw MIDI value 0–127), sent as MIDI CC 7. Default
    // for sessions saved before the setting existed.
    const volume = Number.isFinite(cfg.volume) ? cfg.volume : 127;
    el.querySelector('.synth-volume').value = volume;
    setTabVolumeBar(el._tab, volume);
    syncSynthMuteButton(el);
    // Hue shift (monophonic panel)
    const hueInput = el.querySelector('.synth-hue-shift');
    hueInput.value = cfg.hue_shift;
    el.querySelector('.hue-shift-val').textContent = `${cfg.hue_shift}°`;
    anchorHueGradient(hueInput, cfg.hue_shift);
    // R/G/B channel toggles (polyphonic panel)
    el.querySelectorAll('.synth-channel-toggle').forEach(btn => {
        const i = Number(btn.dataset.channel);
        btn.classList.toggle('active', !cfg.channel_enabled || !!cfg.channel_enabled[i]);
    });
    // Note lengths: two independent states (see synth/note-lengths.js), the
    // normal set and the play pattern's single step length. Only stored here:
    // the buttons are rendered from them once the whole card state (play
    // pattern included) is in place, at the end of this function.
    el._normalLengths = normalizeLengths(cfg.note_lengths);
    el._patternLength = isNoteLength(cfg.pattern_length) ? cfg.pattern_length : null;
    el.querySelector('.synth-reverse-note-length').classList.toggle('active', !!cfg.note_length_reversed);
    el.querySelector('.synth-note-length-section').classList.toggle('reversed', !!cfg.note_length_reversed);
    el.querySelector('.synth-note-length-ternary').classList.toggle('active', !!cfg.note_length_ternary);
    // Sustain: false by default (pizzicato) — also the backend's default
    // for sessions saved before the option existed
    el.querySelector('.synth-note-sustain').classList.toggle('active', !!cfg.note_sustain);
    // Legato tie: false by default; only acts with the sustain on
    el.querySelector('.synth-note-legato').classList.toggle('active', !!cfg.note_legato);
    syncLegatoAvailability(el);
    // Master-tempo quantize: toggle only (the resync period is derived from
    // the time signature on the backend)
    const quantizeBtn = el.querySelector('.synth-quantize');
    quantizeBtn.classList.toggle('active', !!cfg.quantize);
    quantizeBtn.setAttribute('aria-pressed', String(!!cfg.quantize));
    // Chance: toggle + play probability (1-100 %, default 100 for sessions
    // saved before the option existed)
    const chanceBtn = el.querySelector('.synth-chance');
    const chanceProbInput = el.querySelector('.synth-chance-probability');
    chanceBtn.classList.toggle('active', !!cfg.chance);
    chanceBtn.setAttribute('aria-pressed', String(!!cfg.chance));
    chanceProbInput.classList.toggle('inactive', !cfg.chance);
    const chanceProb = Number.isFinite(cfg.chance_probability)
        ? Math.min(100, Math.max(1, Math.round(cfg.chance_probability)))
        : 100;
    chanceProbInput.value = String(chanceProb);
    // Note ranges (mono + one per voice)
    const setRange = (group, toggles) => ['bass', 'medium', 'treble'].forEach((kind, i) => {
        group.querySelector(`.synth-${kind}`).classList.toggle('active', !!(toggles && toggles[i]));
    });
    setRange(el.querySelector('.synth-mode-panel-mono .synth-note-range'), cfg.mono_note_range);
    el.querySelectorAll('.synth-mode-panel-poly .synth-note-range').forEach((group, i) => {
        setRange(group, cfg.voice_note_ranges && cfg.voice_note_ranges[i]);
    });
    // Scale quantization (shared by both panels; defaults for sessions
    // saved before the option existed). The select is rebuilt with the
    // restored scale as the active one: a same-named config entry with
    // different notes, or a globally disabled/removed scale, becomes a
    // ghost option so the session's own definition stays selectable.
    const scale = cfg.scale;
    const scaleRoot = Number.isInteger(cfg.scale_root) ? cfg.scale_root : 0;
    el.querySelectorAll('.synth-scale').forEach(sel => applyScaleSelection(sel, scale));
    el.querySelectorAll('.synth-scale-root').forEach(sel => { sel.value = String(scaleRoot); });
    // Measure accent: the stored pattern (defaulting to the backend's 4/4
    // hierarchy) and the enable state. The grid itself is rebuilt for the
    // current global time signature.
    el._accentPattern = Array.isArray(cfg.accent_pattern) && cfg.accent_pattern.length === 16
        ? cfg.accent_pattern.slice()
        : ['strong', 'weak', 'normal', 'weak', ...Array.from({ length: 12 }, () => 'off')];
    const accentToggle = el.querySelector('.synth-accent-toggle');
    accentToggle.classList.toggle('active', !!cfg.accent_enabled);
    accentToggle.setAttribute('aria-pressed', String(!!cfg.accent_enabled));
    el.querySelector('.synth-accent-section').classList.toggle('hidden', !cfg.accent_enabled);
    renderAccentGrid(el);
    // Monophonic hue -> note mapping and its ruler (sectors or note ranges).
    setNoteMapping(el, cfg.note_mapping);
    updateHueRuler(el);
    // The note-range summary follows the restored mode, ranges and scale
    updateNoteRangeInfo(el);
    // Play pattern: disabled by default; sessions and templates saved before
    // the option existed have no field and fall back to "every step plays".
    applyPlayPattern(el, cfg.play_pattern);
    // The config it just restored may leave a single note length (copying
    // another synth's parameters): the rhythm highlight is dropped if it no
    // longer has a nuance to show.
    refreshHighlightState(el);
}

// One bass/medium/treble filter group: used four times per card
// (monophonic note + each of the three polyphonic voices)
function noteRangeGroup() {
    return getTemplate('synth-note-range');
}

// Fills a synth card's MIDI output `<select>` from the backend port list.
// `desired` is the port to select (the card's config at creation, or the
// current value on a hot-plug refresh). When it is missing the select falls
// back to the virtual port, otherwise to the first physical one, and the
// backend is told — on both sides of the UI/backend boundary. A missing
// `desired` (a fresh card with no explicit choice) keeps the first port
// without pushing anything.
function populateMidiPortSelect(el, desired) {
    const select = el.querySelector('.synth-midi-port');
    if (!select) return;
    invoke('list_midi_ports').then(ports => {
        // Port names come from the OS (any local process can create a
        // virtual port with an arbitrary name): built as text nodes, never
        // parsed as HTML
        let portChange = null;
        if (ports.length === 0) {
            select.replaceChildren(new Option(t('synth.noMidiPort'), '0'));
        } else {
            select.replaceChildren(...ports.map(p =>
                new Option(p.isVirtual ? t('synth.virtualPort') : p.name, String(p.index))
            ));
            const target = Number(desired);
            if (Number.isFinite(target) && ports.some(p => p.index === target)) {
                select.value = String(target);
            } else {
                const fallback = ports.find(p => p.isVirtual) || ports[0];
                select.value = String(fallback.index);
                if (Number.isFinite(target)) {
                    portChange = invoke('set_synth_midi_port', { id: Number(el.dataset.synthId), port: fallback.index });
                }
            }
        }
        // The program display depends on the port: refresh it once the
        // backend has applied the (possibly fallback) port, so the
        // bank/program re-sent there is reflected.
        if (portChange) {
            portChange
                .then(() => updateProgramDisplay(el))
                .catch(err => console.error('Error in set_synth_midi_port:', err));
        } else {
            updateProgramDisplay(el);
        }
        updateVolumeSharedChannelWarnings();
    }).catch(err => console.error('Error in list_midi_ports:', err));
}

// Re-lists the MIDI output ports of every synth card, preserving each
// card's current selection: a device hot-plugged (or unplugged) while the
// app runs must appear without a restart (see the backend's
// `midi-ports-changed` event).
export function refreshMidiPortSelects() {
    document.querySelectorAll('.synth-block').forEach(el => {
        const select = el.querySelector('.synth-midi-port');
        if (select) populateMidiPortSelect(el, Number(select.value));
    });
}

// Puts a synth's playhead back at the start of its sequence (the card's
// rewind button, and the Cmd/Ctrl+Alt+1–8 shortcut targeting the Nth
// synth). Works while the synth is playing: the next tick reads pixel 0.
export function resetSynthCursor(id) {
    invoke('reset_synth_cursor', { id })
        .catch(err => console.error('Error in reset_synth_cursor:', err));
}

export function createSynthElement(id, cfg = null) {
    const el = getTemplate('synth-card');
    el.dataset.synthId = id;

    // Updates the `id` binding this function's closures capture, so every
    // listener below keeps targeting the right synth after the ids are
    // renumbered to match the display order (see renumberSynthIds).
    el._setSynthId = newId => { id = newId; };

    // Seed the display number first: the tab's tooltip below derives
    // from it via synthDisplayName. Backend-driven creation provides it;
    // older contexts (none today) fall back to the id.
    synthDisplayNumbers.set(id, cfg?.display_number ?? id);

    // Compact tab in the first column: drag handle + play/pause. The
    // synth's title appears in the tooltip only. Shares the `id` binding
    // with the card's own listeners, so it follows the renumbering too.
    const tab = getTemplate('synth-tab');
    tab.dataset.synthId = id;
    tab.title = synthDisplayName(id);
    const tabPlayBtn = tab.querySelector('.synth-tab-play');
    setPlayButtonState(tabPlayBtn, false);
    tabPlayBtn.addEventListener('click', () => onSynthPlayClick(id, el));
    initTabDrag(tab, el);
    synthTabs.appendChild(tab);
    el._tab = tab;

    // Color: reuse a pre-seeded entry (session load), or take the first
    // palette color not already used by another synth — falling back to
    // rotation when the palette is exhausted
    const palette = getSynthColors();
    const seededColor = synthColors.get(id);
    const usedColors = new Set(synthColors.values());
    const defaultColor = seededColor
        || palette.find(c => !usedColors.has(c))
        || palette[(synthColors.size) % palette.length];
    synthColors.set(id, defaultColor);

    // The tab carries its synth's identification color (handle icon +
    // left/top/bottom borders) via a CSS variable, kept in sync with the
    // color picker below. The card does the same for its own borders.
    tab.style.setProperty('--synth-tab-color', defaultColor);
    el.style.setProperty('--synth-color', defaultColor);

    const channelOptions = Array.from({ length: 16 }, (_, i) =>
        `<option value="${i}">${t('synth.channelOption', { number: i + 1 })}</option>`
    ).join('');

    // Bank select options: "–" (no Bank Select) + the 16 letters A–P
    const bankOptions = ['–', ...Array.from({ length: 16 }, (_, i) =>
        String.fromCharCode(65 + i))]
        .map(letter => `<option value="${letter === '–' ? '' : letter}">${letter}</option>`)
        .join('');

    // One cloned swatch per palette entry: the identification color travels
    // through the --swatch-color custom property (painted by the SCSS), never
    // through a style attribute in a string of markup.
    const colorSwatches = palette.map(c => {
        const swatch = getTemplate('color-swatch');
        swatch.dataset.color = c;
        swatch.title = c;
        swatch.style.setProperty('--swatch-color', c);
        return swatch;
    });

    // Hydrate what the static template can't express: the dynamic
    // option lists (i18n- and config-driven), the palette swatches, the
    // four note-range groups and the identification color (inherited by the
    // disc and the header through --synth-color)
    el.querySelector('.color-swatches').replaceChildren(...colorSwatches);
    el.querySelector('.synth-channel').innerHTML = channelOptions;
    el.querySelector('.program-bank-manual').innerHTML = bankOptions;
    el.querySelector('.synth-reading-direction').innerHTML = readingDirectionOptions;
    el.querySelectorAll('[data-include="note-range-group"]').forEach(slot => slot.replaceWith(noteRangeGroup()));

    // Translate everything marked with data-i18n* above, plus the elements
    // whose text depends on dynamic state (title, play button, pixel info).
    applyTranslations(el);
    applyNoteRangeTitles(el);
    el.querySelector('.synth-title-label').textContent = synthDisplayName(id);
    setPlayButtonState(el.querySelector('.synth-play'), false);
    el.querySelector('.synth-mode-btn[data-mode="monophonic"]').textContent = t('synth.modeMonophonic');
    el.querySelector('.synth-mode-btn[data-mode="polyphonic"]').textContent = t('synth.modePolyphonic');

    el.querySelector('.synth-pixel-info').textContent = t('synth.pixelInfoEmpty');

    // Reflect the backend-driven initial state (default-synth template)
    if (cfg) applySynthConfig(el, cfg);

    el.querySelector('.synth-play').addEventListener('click', () => onSynthPlayClick(id, el));

    // ---- Custom name: double-click the title to rename it ----
    const titleLabel = el.querySelector('.synth-title-label');
    titleLabel.addEventListener('dblclick', () => {
        if (el.querySelector('.synth-title-input')) return; // already editing

        const input = document.createElement('input');
        input.type = 'text';
        input.className = 'synth-title-input';
        input.maxLength = 32;
        input.value = synthNames.get(id) ?? '';

        titleLabel.classList.add('hidden');
        titleLabel.after(input);
        input.focus();
        input.select();

        let closed = false;
        const close = () => {
            if (closed) return;
            closed = true;
            input.remove();
            titleLabel.classList.remove('hidden');
        };
        const commit = () => {
            if (closed) return;
            const name = input.value.trim();
            if (name) synthNames.set(id, name);
            else synthNames.delete(id);
            appEvents.emit('session-dirty');
            invoke('set_synth_name', { id, name: input.value })
                .catch(err => console.error('Error in set_synth_name:', err));
            titleLabel.textContent = synthDisplayName(id);
            if (tab) tab.title = synthDisplayName(id);
            close();
        };
        const cancel = () => {
            close();
        };

        input.addEventListener('keydown', (e) => {
            // Enter commits, Escape cancels; stopPropagation prevents the
            // global Escape handler (zone picking) from firing as well
            e.stopPropagation();
            if (e.key === 'Enter') commit();
            else if (e.key === 'Escape') cancel();
        });
        input.addEventListener('blur', commit);
    });
    el.querySelector('.synth-step-forward').addEventListener('click', () => {
        invoke('step_synth', { id })
            .catch(err => console.error('Error in step_synth:', err));
    });

    // ---- Channel volume (raw MIDI value 0–127), sent as MIDI CC 7 ----
    // Editable live while playing. Scrolling over the input adjusts the
    // value by ±1; the wheel's page scroll is suppressed while over it.
    const volumeInput = el.querySelector('.synth-volume');
    const sendSynthVolume = () => {
        let volume = Math.round(Number(volumeInput.value));
        if (!Number.isFinite(volume)) volume = 127;
        volume = Math.max(0, Math.min(127, volume));
        volumeInput.value = String(volume);
        setTabVolumeBar(tab, volume);
        syncSynthMuteButton(el);
        invoke('set_synth_volume', { id, volume })
            .catch(err => console.error('Error in set_synth_volume:', err));
    };
    // Nudges the volume by the given delta and sends it. Shared by the
    // input's own wheel and the tab's: the tab carries the volume bar,
    // so scrolling over it adjusts the value the same way.
    const adjustSynthVolume = (delta) => {
        let current = Math.round(Number(volumeInput.value));
        if (!Number.isFinite(current)) current = 127;
        const next = Math.max(0, Math.min(127, current + delta));
        volumeInput.value = String(next);
        sendSynthVolume();
    };
    // Wheel/trackpad sensitivity: trackpads emit a continuous stream of
    // small deltas (two-finger scroll), which made the adjustment far
    // too fast — each event moved the value by ±1. The deltas are
    // accumulated instead, and one step is applied per configured
    // trackpad threshold of accumulated units, so a trackpad swipe
    // adjusts smoothly and slowly. Mouse-wheel notches (isWheelNotch)
    // bypass the accumulator and apply ±1 per notch directly. The input
    // itself is covered by the delegated document-level input stepper
    // (same thresholds); this listener covers the tab, whose volume bar
    // adjusts the value the same way.
    let volumeWheelAccum = 0;
    const onVolumeWheel = (e) => {
        e.preventDefault();
        // Same effective delta as the delegated stepper: on macOS,
        // Shift+scroll can arrive as horizontal deltas only
        const delta = e.deltaY !== 0 ? e.deltaY : (e.shiftKey ? e.deltaX : 0);
        if (isWheelNotch(e, delta)) {
            volumeWheelAccum = 0; // discrete notch: no accumulation
            adjustSynthVolume(delta < 0 ? 1 : -1);
            return;
        }
        volumeWheelAccum += delta;
        const threshold = getTrackpadThreshold();
        const steps = Math.trunc(volumeWheelAccum / threshold);
        if (steps === 0) return;
        volumeWheelAccum -= steps * threshold;
        adjustSynthVolume(-steps);
    };
    volumeInput.addEventListener('change', sendSynthVolume);
    // Vertical click-and-drag: the value previews live (the tab's volume
    // bar follows) and is committed once, on release.
    attachVerticalDrag(volumeInput, {
        min: 0, max: 127, step: 1, defaultValue: 127,
        onPreview: v => setTabVolumeBar(tab, v),
    });
    tab.addEventListener('wheel', onVolumeWheel, { passive: false });
    // Mute button (the speaker icon): same toggle as the Alt+1-8 shortcut
    el.querySelector('.synth-mute').addEventListener('click', () => toggleSynthMute(id));

    // ---- Synth play pattern: only the checked steps play a pixel ----
    // The toggle sits next to the volume; the grid only shows while it is
    // on. Every update goes through the backend (source of truth) and is
    // reflected from the returned pattern: section addition/removal and the
    // 16-step cap are validated in Rust, like the "at least one checked
    // step" invariant.
    const playPatternBtn = el.querySelector('.synth-play-pattern');
    const playPatternAddBtn = el.querySelector('.synth-play-pattern-add');
    const playPatternRemoveBtn = el.querySelector('.synth-play-pattern-remove');
    const playPatternStepButtons = Array.from(el.querySelectorAll('.play-pattern-step'));

    const persistPlayPattern = (pattern) => invoke('set_synth_play_pattern', {
        id,
        enabled: pattern.enabled,
        steps: pattern.steps,
        sections: pattern.sections,
    });

    playPatternBtn.addEventListener('click', async () => {
        const enabled = !el.classList.contains('play-pattern-on');
        const pattern = withEnabled(el._playPattern, enabled, playPatternNumerator());
        try {
            // First activation: the pattern's step length is resolved now — the
            // shortest of the normal set — and stored, so both sides agree and
            // the choice survives the next round trip through normal mode
            // (later activations reuse it, the backend pins it the same way).
            if (enabled && el._patternLength == null) {
                const patternLength = resolvePatternLength(el._normalLengths, null);
                await invoke('set_synth_pattern_length', { id, length: patternLength });
                el._patternLength = patternLength;
            }
            applyPlayPattern(el, await persistPlayPattern(pattern));
            appEvents.emit('session-dirty');
        } catch (err) {
            console.error('Error in set_synth_play_pattern:', err);
        }
    });

    playPatternStepButtons.forEach((btn, index) => {
        btn.addEventListener('click', async () => {
            const { pattern, refused } = toggleStep(el._playPattern, playPatternNumerator(), index);
            if (refused) {
                flashPlayPatternStep(btn);
                return;
            }
            try {
                applyPlayPattern(el, await persistPlayPattern(pattern));
                appEvents.emit('session-dirty');
            } catch (err) {
                console.error('Error in set_synth_play_pattern:', err);
            }
        });
    });

    playPatternAddBtn.addEventListener('click', async () => {
        if (!canAddSection(el._playPattern, playPatternNumerator())) return;
        try {
            const pattern = await invoke('add_synth_play_pattern_section', { id });
            applyPlayPattern(el, pattern);
            appEvents.emit('session-dirty');
        } catch (err) {
            console.error('Error in add_synth_play_pattern_section:', err);
        }
    });

    playPatternRemoveBtn.addEventListener('click', async () => {
        if (!canRemoveSection(el._playPattern, playPatternNumerator())) return;
        try {
            const pattern = await invoke('remove_synth_play_pattern_section', { id });
            applyPlayPattern(el, pattern);
            appEvents.emit('session-dirty');
        } catch (err) {
            console.error('Error in remove_synth_play_pattern_section:', err);
        }
    });

    // ---- Highlight: what this synth will play, painted over the image ----
    // Off -> Note -> Rhythm -> Off (see synth/highlight.js). The state is
    // purely visual: not saved with the session and not sent to the mirror.
    wireHighlightButton(el);

    // LFO modulation target: the channel volume can be driven by an image LFO.
    // The effective value is pushed to the backend by the LFO loop; the target
    // key follows the synth id renumbering (see renumberSynthIds). The amplitude
    // is `relative`: it is a percentage of the synth's own volume (not of the
    // 0–127 half-range), so 50 % of a volume of 100 swings ±50 and a muted
    // synth (volume 0) stays silent.
    registerLfoTarget(lfoSynthVolumeKey(id), {
        element: volumeInput,
        relative: true,
        apply: (value) => invoke('set_synth_volume', {
            id: Number(el.dataset.synthId),
            volume: Math.round(value),
        }).catch(err => console.error('Error in set_synth_volume:', err)),
        label: () => {
            const name = el.querySelector('.synth-title-label')?.textContent?.trim() || '';
            const title = t('synth.volumeLabel');
            return name ? `${name} · ${title}` : title;
        },
        display: (value) => setTabVolumeBar(el._tab, Math.round(value)),
    });
    attachLfoAssignButton(el.querySelector('.synth-playback .lfo-assign-btn'), lfoSynthVolumeKey(id));

    // ---- Program: bank (A–P) + program (1–128) sent to the instrument ----
    // Both inputs are always visible; each change sends the current
    // selection (see sendProgramSelection). The display also reflects
    // programs learned from the MIDI input.
    el.querySelector('.program-bank-manual')
        .addEventListener('change', () => sendProgramSelection(id, el));
    const programNumberInput = el.querySelector('.program-number-manual');
    programNumberInput.addEventListener('change', () => sendProgramSelection(id, el));
    // Vertical click-and-drag; an empty field starts from program 1.
    attachVerticalDrag(programNumberInput, { min: 1, max: 128, step: 1, defaultValue: 1 });
    updateProgramDisplay(el);
    el.querySelector('.synth-rewind').addEventListener('click', () => resetSynthCursor(id));
    el.querySelector('.synth-remove').addEventListener('click', () => onSynthRemoveClick(id, el));

    // Color disc (left of the title) → toggle the picker
    const colorDisc   = el.querySelector('.synth-color-disc');
    const colorPicker = el.querySelector('.synth-color-picker');
    const toggleColorPicker = (e) => {
        e.stopPropagation(); // must not expand a collapsed card
        // Close any other open pickers
        document.querySelectorAll('.synth-color-picker').forEach(p => {
            if (p !== colorPicker) p.classList.add('hidden');
        });
        const opened = !colorPicker.classList.toggle('hidden');
        // The picker is anchored under the disc: when the card is partially
        // scrolled out of the list, scroll it fully into view instead of
        // leaving it clipped by the .synth-devices scroll container.
        if (opened) colorPicker.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    };
    colorDisc.addEventListener('click', toggleColorPicker);
    // The disc is a role="button": activate it from the keyboard too
    colorDisc.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
            e.preventDefault();
            toggleColorPicker(e);
        }
    });

    // Click on a color
    colorPicker.querySelectorAll('.color-swatch').forEach(btn => {
        btn.addEventListener('click', () => {
            const color = btn.dataset.color;
            appEvents.emit('session-dirty');
            synthColors.set(id, color);
            tab.style.setProperty('--synth-tab-color', color);
            // Repaints the disc and the header too (both read --synth-color)
            el.style.setProperty('--synth-color', color);
            colorPicker.classList.add('hidden');
            // Redraw the highlight with the new color
            redrawAllHighlights();
        });
    });

    // Close the picker when clicking elsewhere: a single delegated document
    // listener (see the module constants) closes every picker whose card the
    // click left, so no per-card listener outlives the card.

    el.querySelector('.synth-channel').addEventListener('change', (e) => {
        invoke('set_synth_channel', { id, channel: Number(e.target.value) })
            .catch(err => console.error('Error in set_synth_channel:', err));
        updateProgramDisplay(el);
        updateVolumeSharedChannelWarnings();
    });

    // MIDI output port: one connection per port is opened lazily by the
    // backend, so several synths can drive different MIDI interfaces. The
    // app's own virtual port (shown first, for routing into a DAW) is
    // labeled through i18n; physical ports keep their system name. The
    // select is filled here and re-filled on a hot-plug (see
    // refreshMidiPortSelects).
    populateMidiPortSelect(el, cfg?.midi_port);
    const midiPortSelect = el.querySelector('.synth-midi-port');
    midiPortSelect.addEventListener('change', (e) => {
        // The backend re-sends the synth's bank/program on the new port
        // (when a program is defined): refresh the display once it is
        // done, so the selection stays identical instead of showing the
        // new channel's previously known program in the meantime.
        invoke('set_synth_midi_port', { id, port: Number(e.target.value) })
            .then(() => updateProgramDisplay(el))
            .catch(err => console.error('Error in set_synth_midi_port:', err));
        updateVolumeSharedChannelWarnings();
    });

    // Tempo relative to the main metronome (e.g. 0.5 = one pixel every two ticks)
    el.querySelector('.synth-tempo').addEventListener('change', (e) => {
        invoke('set_synth_tempo', { id, tempo: parseTempoRatio(e.target.value) })
            .catch(err => console.error('Error in set_synth_tempo:', err));
        updateZonesLabel(id);
    });

    // ---- Loop / back-and-forth (mutually exclusive) ----
    const loopBtn = el.querySelector('.synth-loop-btn');
    const backNForthBtn = el.querySelector('.synth-back-n-forth-btn');
    loopBtn.addEventListener('click', () => {
        const loopEnabled = !loopBtn.classList.contains('active');
        loopBtn.classList.toggle('active', loopEnabled);
        if (loopEnabled) backNForthBtn.classList.remove('active');
        invoke('set_synth_loop', { id, loopEnabled })
            .catch(err => console.error('Error in set_synth_loop:', err));
    });
    backNForthBtn.addEventListener('click', () => {
        const enabled = !backNForthBtn.classList.contains('active');
        backNForthBtn.classList.toggle('active', enabled);
        if (enabled) loopBtn.classList.remove('active');
        invoke('set_synth_back_n_forth', { id, enabled })
            .catch(err => console.error('Error in set_synth_back_n_forth:', err));
    });

    // ---- Reading direction: left→right / right→left / top→bottom /
    // bottom→top ----
    const directionSelect = el.querySelector('.synth-reading-direction');
    directionSelect.addEventListener('change', () => {
        invoke('set_synth_reading_direction', { id, direction: directionSelect.value })
            .catch(err => console.error('Error in set_synth_reading_direction:', err));
    });

    // ---- Sorted reading: the pixels follow their absolute position in
    // the image instead of being read zone by zone ----
    const sortBtn = el.querySelector('.synth-sort-btn');
    sortBtn.addEventListener('click', () => {
        const enabled = !sortBtn.classList.contains('active');
        sortBtn.classList.toggle('active', enabled);
        invoke('set_synth_sorted_reading', { id, enabled })
            .catch(err => console.error('Error in set_synth_sorted_reading:', err));
    });

    // ---- Monophonic / polyphonic mode ----
    const modeBtns  = el.querySelectorAll('.synth-mode-btn');

    modeBtns.forEach(btn => {
        btn.addEventListener('click', async () => {
            const newMode = btn.dataset.mode;
            if (btn.classList.contains('active')) return; // already the active mode
            try {
                await invoke('set_synth_mode', { id, mode: newMode });
                setSynthMode(el, newMode);
                updateNoteRangeInfo(id);
                invalidateHighlight(id);
            } catch (err) {
                console.error('Error in set_synth_mode:', err);
            }
        });
    });

    // ---- Hue shift (monophonic mode) ----
    const hueShiftInput = el.querySelector('.synth-hue-shift');
    const hueShiftVal    = el.querySelector('.hue-shift-val');
    hueShiftInput.addEventListener('input', () => {
        const hueShift = Number(hueShiftInput.value);
        hueShiftVal.textContent = `${hueShift}°`;
        anchorHueGradient(hueShiftInput, hueShift);
        updateHueRuler(el);
        invoke('set_synth_hue_shift', { id, hueShift })
            .catch(err => console.error('Error in set_synth_hue_shift:', err));
        invalidateHighlight(id);
    });

    // ---- Monophonic hue -> note mapping: linear / sectors low->high /
    // sectors high->low. The sector ruler only shows in the sector modes.
    el.querySelectorAll('.synth-note-mapping-btn').forEach(btn => {
        btn.addEventListener('click', () => {
            const mapping = btn.dataset.mapping;
            if (btn.classList.contains('active')) return;
            setNoteMapping(el, mapping);
            updateHueRuler(el);
            invoke('set_synth_note_mapping', { id, mapping })
                .catch(err => console.error('Error in set_synth_note_mapping:', err));
            invalidateHighlight(id);
        });
    });

    // LFO modulation target: the hue shift can be driven by an image LFO
    // (monophonic mode). The effective value is pushed to the backend by the
    // LFO loop; the target key follows the synth id renumbering (see
    // renumberSynthIds).
    registerLfoTarget(lfoSynthHueKey(id), {
        element: hueShiftInput,
        ghost: el.querySelector('.synth-hue-section .lfo-ghost'),
        // The hue is a circle: the modulation wraps around 0°/360°.
        wrap: true,
        apply: (value) => {
            const pushed = invoke('set_synth_hue_shift', {
                id: Number(el.dataset.synthId),
                hueShift: Math.round(value),
            }).catch(err => console.error('Error in set_synth_hue_shift:', err));
            // The highlighted notes follow the modulation too (dropped when
            // another synth carries the picture). The picture is a full-grid
            // buffer: a fast LFO would have it recomputed on every tick, so
            // the refresh is floored (a few per second is plenty).
            invalidateHighlight(Number(el.dataset.synthId), { minIntervalMs: 200 });
            return pushed;
        },
        label: () => {
            const name = el.querySelector('.synth-title-label')?.textContent?.trim() || '';
            const title = t('synth.hueShift');
            return name ? `${name} · ${title}` : title;
        },
        display: (value) => { hueShiftVal.textContent = `${Math.round(value)}°`; },
    });
    attachLfoAssignButton(el.querySelector('.synth-hue-section .lfo-assign-btn'), lfoSynthHueKey(id));

    // ---- Note range filters (bass / medium / treble) ----
    // Mono panel has one filter for the single note; each polyphonic voice
    // has its own. Toggles are cumulative and all-off means full 0–127.
    el.querySelectorAll('.synth-note-range button').forEach(btn => {
        btn.addEventListener('click', () => {
            btn.classList.toggle('active');
            sendSynthNoteRanges(id, el);
            updateHueRuler(el);
            updateNoteRangeInfo(id);
        });
    });

    // ---- Scale quantization: gamme + tonique ----
    // One setting for the whole synth, mirrored in the mono and poly
    // panels: changing either select syncs the other. Every derived
    // note is snapped to the nearest degree of the chosen scale that
    // stays within the enabled note ranges.
    const scaleSelects = el.querySelectorAll('.synth-scale');
    const scaleRootSelects = el.querySelectorAll('.synth-scale-root');
    // Rebuild the options while preserving the definition applySynthConfig
    // may have restored from a session (an innerHTML reset would otherwise
    // drop it back to the first scale).
    const restoredScale = selectedScaleDef(scaleSelects[0]);
    scaleSelects.forEach(sel => {
        applyScaleSelection(sel, restoredScale);
    });
    scaleRootSelects.forEach(sel => {
        const current = sel.value || '0';
        sel.innerHTML = NOTE_NAMES
            .map((name, i) => `<option value="${i}">${name}</option>`)
            .join('');
        sel.value = current;
    });
    const sendSynthScale = () => {
        const scale = selectedScaleDef(scaleSelects[0]);
        const root = Number(scaleRootSelects[0].value);
        if (!scale) return;
        invoke('set_synth_scale', { id, scale, root })
            .catch(err => console.error('Error in set_synth_scale:', err));
        updateHueRuler(el);
        updateNoteRangeInfo(id);
        invalidateHighlight(id);
    };
    scaleSelects.forEach(sel => sel.addEventListener('change', () => {
        const index = sel.selectedIndex;
        scaleSelects.forEach(other => { other.selectedIndex = index; });
        sendSynthScale();
    }));
    scaleRootSelects.forEach(sel => sel.addEventListener('change', () => {
        scaleRootSelects.forEach(other => { other.value = sel.value; });
        sendSynthScale();
    }));

    // ---- Hover-note preview: hovering the grid shows the note this synth
    // would play for the pixel under the cursor (exclusive mode). The Scale
    // title is the control, like the Zones title for the highlight. ----
    el.querySelector('.synth-scale-title').addEventListener('click', (e) => {
        toggleGridNoteInfo(id, el, e.currentTarget);
    });

    // ---- Note lengths: brightness → duration mapping ----
    // The click writes only the state of the mode the card is in (see
    // synth/note-lengths.js): the normal set, where the last remaining length
    // cannot be unchecked, or the play pattern's single step length, where the
    // selection is exclusive and clicking the active one keeps it. The two
    // states never overwrite each other.
    el.querySelectorAll('.note-length-btn').forEach(btn => {
        btn.addEventListener('click', () => {
            const patternOn = el.classList.contains('play-pattern-on');
            const before = el._patternLength ?? null;
            const next = clickLength({
                normalLengths: el._normalLengths,
                patternLength: el._patternLength,
                patternEnabled: patternOn,
            }, btn.dataset.length);
            el._normalLengths = next.normalLengths;
            el._patternLength = next.patternLength;
            renderNoteLengthState(el);
            if (patternOn) {
                // The normal set is left untouched: every step now takes this
                // single length (rests included) and the backend no longer
                // looks at the brightness.
                if (el._patternLength !== before) {
                    invoke('set_synth_pattern_length', { id, length: el._patternLength })
                        .catch(err => console.error('Error in set_synth_pattern_length:', err));
                }
            } else {
                sendSynthNoteLengths(id, el);
            }
            updateZonesLabel(id);
        });
    });
    // Sync the initial state (the template's quarter note, or the restored
    // configuration) with the backend, then reflect it: a card built without a
    // configuration never went through applyPlayPattern.
    sendSynthNoteLengths(id, el);
    renderNoteLengthState(el);
    el.querySelector('.synth-reverse-note-length').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        const reversed = !btn.classList.contains('active');
        btn.classList.toggle('active', reversed);
        el.querySelector('.synth-note-length-section').classList.toggle('reversed', reversed);
        invoke('set_synth_note_length_reversed', { id, reversed })
            .catch(err => console.error('Error in set_synth_note_length_reversed:', err));
        updateZonesLabel(id);
        invalidateHighlight(id);
    });
    // Ternary division (triplets): the enabled lengths are reinterpreted
    // as 3-in-the-time-of-2. Inactive = binary (nominal values).
    el.querySelector('.synth-note-length-ternary').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        const ternary = !btn.classList.contains('active');
        btn.classList.toggle('active', ternary);
        invoke('set_synth_note_length_ternary', { id, ternary })
            .catch(err => console.error('Error in set_synth_note_length_ternary:', err));
        updateZonesLabel(id);
        invalidateHighlight(id);
    });

    // ---- Note articulation: sustained vs pizzicato ----
    // Active = each note holds its full length (the Note Off arrives with
    // the next note). Inactive = pizzicato: the Note Off is sent right
    // after the Note On and the instrument's natural decay shapes the
    // tail. The reading rhythm (note lengths) is unchanged.
    el.querySelector('.synth-note-sustain').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        const sustain = !btn.classList.contains('active');
        btn.classList.toggle('active', sustain);
        syncLegatoAvailability(el);
        invoke('set_synth_note_sustain', { id, sustain })
            .catch(err => console.error('Error in set_synth_note_sustain:', err));
    });

    // ---- Legato tie: hold identical consecutive notes instead of
    // re-articulating each pixel. Only acts with the sustain on.
    el.querySelector('.synth-note-legato').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        const legato = !btn.classList.contains('active');
        btn.classList.toggle('active', legato);
        invoke('set_synth_note_legato', { id, legato })
            .catch(err => console.error('Error in set_synth_note_legato:', err));
    });

    // ---- Master-tempo quantize: realign the step grid on the bar ----
    // The toggle enables the periodic resync; the period is derived from the
    // time signature on the backend. Safe to change while playing: the
    // metronome thread reads it live.
    const quantizeBtn = el.querySelector('.synth-quantize');
    quantizeBtn.addEventListener('click', () => {
        const enabled = !quantizeBtn.classList.contains('active');
        quantizeBtn.classList.toggle('active', enabled);
        quantizeBtn.setAttribute('aria-pressed', String(enabled));
        invoke('set_synth_quantize', { id, enabled })
            .catch(err => console.error('Error in set_synth_quantize:', err));
    });

    // ---- Note offset: fixed delay of each step's notes, in percent of the
    // synth's own step. Safe to change while playing: the metronome reads it
    // live on the next step, and a zero value is the historical behavior.
    const noteOffsetInput = el.querySelector('.synth-note-offset');
    noteOffsetInput.addEventListener('change', () => {
        const raw = Math.round(Number(noteOffsetInput.value));
        const offset = Number.isFinite(raw)
            ? Math.min(50, Math.max(0, Math.round(raw / 5) * 5))
            : 0;
        noteOffsetInput.value = String(offset);
        invoke('set_synth_note_offset', { id, offset })
            .catch(err => console.error('Error in set_synth_note_offset:', err));
    });
    // Vertical click-and-drag, stepped by 5 like the field's own step.
    attachVerticalDrag(noteOffsetInput, { min: 0, max: 50, step: 5, defaultValue: 0 });

    // ---- Chance: random play probability per step ----
    // The toggle enables the draw; the number input sets the play
    // probability in percent (1-100). Both are safe to change while
    // playing: the metronome thread reads them live and re-rolls on every
    // step, so a loop differs from one pass to the next.
    const chanceBtn = el.querySelector('.synth-chance');
    const chanceProbInput = el.querySelector('.synth-chance-probability');
    chanceBtn.addEventListener('click', () => {
        const enabled = !chanceBtn.classList.contains('active');
        chanceBtn.classList.toggle('active', enabled);
        chanceBtn.setAttribute('aria-pressed', String(enabled));
        chanceProbInput.classList.toggle('inactive', !enabled);
        invoke('set_synth_chance', { id, enabled })
            .catch(err => console.error('Error in set_synth_chance:', err));
    });
    chanceProbInput.addEventListener('change', () => {
        const raw = Math.round(Number(chanceProbInput.value));
        const probability = Number.isFinite(raw) ? Math.min(100, Math.max(1, raw)) : 100;
        chanceProbInput.value = String(probability);
        invoke('set_synth_chance_probability', { id, probability })
            .catch(err => console.error('Error in set_synth_chance_probability:', err));
    });
    // Vertical click-and-drag, stepped by 5 like the field's own step.
    attachVerticalDrag(chanceProbInput, { min: 1, max: 100, step: 5, defaultValue: 100 });

    // ---- R/G/B channel toggles (polyphonic mode) ----
    el.querySelectorAll('.synth-channel-toggle').forEach(toggleBtn => {
        toggleBtn.addEventListener('click', () => {
            const channelIndex = Number(toggleBtn.dataset.channel);
            const enabled = !toggleBtn.classList.contains('active');
            toggleBtn.classList.toggle('active', enabled);
            invoke('set_synth_channel_enabled', { id, channelIndex, enabled })
                .catch(err => console.error('Error in set_synth_channel_enabled:', err));
            invalidateHighlight(id);
        });

        // Visual preview of the hovered channel, overlaid on the image
        toggleBtn.addEventListener('mouseenter', () => {
            const channelIndex = Number(toggleBtn.dataset.channel);
            drawChannelOverlay(channelIndex);
        });
        toggleBtn.addEventListener('mouseleave', () => {
            hideChannelOverlay();
        });
    });

    // Initialize the highlight state (visible by default, nothing
    // selected, nothing silenced)
    synthHighlights.set(id, { visible: true, zones: [], muteZones: [] });
    updateZonesLabel(id);

    // Zones value: click to cycle the display mode (beats → seconds →
    // pixels). Global preference: every card switches together.
    el.querySelector('.zones-val').addEventListener('click', () => {
        cycleZonesDisplayMode();
    });

    // Eye button
    el.querySelector('.synth-eye-btn').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        const hi = synthHighlights.get(id);
        hi.visible = !hi.visible;
        btn.classList.toggle('active', hi.visible);
        // During playback this becomes the state kept after stop: the
        // user's last choice wins over the pre-playback snapshot
        hi._wasVisible = hi.visible;
        if (hi.visible) drawRangeHighlight(id);
        else            clearRangeHighlight(id);
        // The mirror's 'active' mode follows the eye buttons
        appEvents.emit('highlights-changed');
    });

    // Zone drawing: arm/cancel the rectangle-drawing mode on the image.
    // Clicking while the lasso is armed switches to the rectangle mode
    // right away instead of merely disarming the lasso.
    el.querySelector('.synth-add-zone-btn').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        if (isZoneMode(id, 'rect')) {
            cancelZonePicking();
        } else {
            startZonePicking(id, btn);
        }
    });

    // Lasso: arm/cancel the free-hand selection mode on the image
    el.querySelector('.synth-lasso-add-zone-btn').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        if (isZoneMode(id, 'lasso')) {
            cancelZonePicking();
        } else {
            startZonePicking(id, btn, 'lasso');
        }
    });

    // Magic wand: 3-state cycle — arm adjacent (blue), switch to
    // non-adjacent (orange "selective" state: every in-tolerance pixel of
    // the whole image), then disarm. The tolerance input shows up in the
    // zones header while the mode is armed on this card.
    el.querySelector('.synth-magic-wand-add-zone-btn').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        if (!isZoneMode(id, 'wand')) {
            startZonePicking(id, btn, 'wand');
        } else if (btn.classList.contains('selective')) {
            cancelZonePicking();
        } else {
            setWandAdjacent(false);
        }
    });
    // Vertical click-and-drag on the wand's tolerance: the value is read
    // directly when the image is clicked, so the live preview is enough. The
    // field is the UI of the shared tool setting (see setWandTolerance): a
    // change here — committed by the drag's release or by blur/Enter — is
    // mirrored on the other cards and saved with the session.
    const toleranceInput = el.querySelector('.magic-wand-tolerance');
    toleranceInput.value = String(wandTolerance);
    toleranceInput.addEventListener('change', () => {
        toleranceInput.value = String(setWandTolerance(toleranceInput.value));
    });
    attachVerticalDrag(toleranceInput, {
        min: 1, max: 255, step: 1, defaultValue: WAND_TOLERANCE_DEFAULT,
    });

    // Select all: the whole image as a single zone (one run per row,
    // no cell enumeration — a large grid must not materialize every
    // cell as a key)
    el.querySelector('.synth-select-all-btn').addEventListener('click', () => {
        if (!viewer.hasImage) return;
        const hi = synthHighlights.get(id);
        if (!hi) return;
    if (isZonePickingId(id)) cancelZonePicking();
    if (gridNoteState.id === id) cancelGridNoteInfo();
        hi.zones = [rectZone(0, 0, viewer.gridW, viewer.gridH)];
        sendSynthZones(id);
        updateZonesLabel(id);
        redrawAllHighlights();
    });

    // Clear all zones: back to nothing selected (and nothing silenced —
    // the silences live within the selection)
    el.querySelector('.synth-clear-zones-btn').addEventListener('click', () => {
        const hi = synthHighlights.get(id);
        if (!hi) return;
        hi.zones = [];
        hi.muteZones = [];
        sendSynthZones(id);
        sendSynthMuteZones(id);
        updateZonesLabel(id);
        redrawAllHighlights();
    });

    // ---- Measure accent: cycle each step through off/strong/normal/weak
    // and toggle the whole accent on/off. The grid's slots follow the
    // global time signature (rebuilt by refreshAccentGrids on a change) ----
    const accentToggle = el.querySelector('.synth-accent-toggle');
    const accentSteps = el.querySelector('.synth-accent-steps');

    const sendAccent = () => {
        invoke('set_synth_accent', {
            id,
            enabled: accentToggle.classList.contains('active'),
            pattern: accentPattern(el),
        }).catch(err => console.error('Error in set_synth_accent:', err));
    };

    accentSteps.addEventListener('click', (event) => {
        const btn = event.target.closest('.accent-step');
        if (!btn) return;
        const slot = Number(btn.dataset.slot);
        const pattern = accentPattern(el);
        const next = ACCENT_LEVELS[(ACCENT_LEVELS.indexOf(pattern[slot]) + 1) % ACCENT_LEVELS.length];
        pattern[slot] = next;
        el._accentPattern = pattern;
        ACCENT_LEVELS.forEach(level => btn.classList.toggle(`level-${level}`, level === next));
        sendAccent();
    });

    accentToggle.addEventListener('click', () => {
        const enabled = !accentToggle.classList.contains('active');
        accentToggle.classList.toggle('active', enabled);
        accentToggle.setAttribute('aria-pressed', String(enabled));
        el.querySelector('.synth-accent-section').classList.toggle('hidden', !enabled);
        sendAccent();
    });

    initVelocityRange(el);

    // ---- Velocity mapping mode: relative (rescaled) vs clamp ----
    // Active = the saturation is rescaled onto [min, max] (the whole
    // range is used whatever the image). Inactive = the velocity is
    // computed on the native 1–127 range, then brought to the nearest
    // bound when outside [min, max] (a floor/ceiling filter).
    el.querySelector('.synth-relative-velocity-range').addEventListener('click', (e) => {
        const btn = e.currentTarget;
        const enabled = !btn.classList.contains('active');
        btn.classList.toggle('active', enabled);
        invoke('set_synth_velocity_relative', { id, enabled })
            .catch(err => console.error('Error in set_synth_velocity_relative:', err));
    });

    // The per-card actions menu (save as template, copy parameters/zones):
    // wired by synth/menu.js through this hook, so cards.js never imports it.
    hooks.initSynthMenu(el);

    // Collapsed card: clicking anywhere but its own controls expands it
    // (the disc stops propagation itself; the color picker stays usable
    // on a collapsed card; the remove button has its own confirm flow and
    // must not toggle the accordion; the eye button toggles the highlight
    // without expanding or activating the card).
    el.addEventListener('click', (e) => {
        if (e.target.closest('.synth-color-disc, .synth-color-picker')) return;
        if (e.target.closest('.synth-remove, .synth-eye-btn')) return;
        if (el.classList.contains('active')) return;
        setActiveSynth(id);
    });

    // First synth of a fresh list: expanded by default
    if (activeSynthId === null) {
        activeSynthId = id;
        el.classList.add('active');
        tab.classList.add('active');
    }

    // Info section (live pixel readout + note-range summary): wire the
    // collapse caret and seed the note-range line now that the mode,
    // ranges and scale selects are all initialized.
    el.querySelector('.synth-info-toggle').addEventListener('click', toggleSynthInfoCollapsed);
    applySynthInfoCollapsed(el);
    updateHueRuler(el);
    updateNoteRangeInfo(el);

    return el;
}

// Clip-then-push with a change guard: an unconditional set_synth_zones
// remaps the playhead and resets the deferred one-shot stop
// (end_pending), which would re-trigger the final note of a finishing
// synth on every value-slider refresh. The clip only removes cells, so
// equal sizes mean nothing changed.

export function updateAllSynthZones() {
    const width = viewer.gridW;
    const height = viewer.gridH;
    const mask = createMask(width, height);
    synthListBody.querySelectorAll('.synth-block').forEach(el => {
        const synthId = Number(el.dataset.synthId);
        const hi = synthHighlights.get(synthId);
        if (!hi) return;

        // Clip the zones to the new grid: cells outside disappear, then the
        // components are recomposed (a clip can split one). The mask pass
        // also tells whether anything was actually clipped, so a value
        // refresh (same grid) sends nothing at all.
        const kept = rasterizeZones(hi.zones, width, height, mask);
        if (kept !== zonesPixelCount(hi.zones)) {
            hi.zones = zonesFromMask(hi.zones, mask, width, height);
            sendSynthZones(synthId);
        }
        // Silences outside the new selection (or the new grid) disappear
        clipMuteZonesToSelection(synthId);
        updateZonesLabel(synthId);
    });
    redrawAllHighlights();
}

// Anchors the hue-shift slider's gradient on its thumb: the gradient is
// rotated by (360 - shift) so the red (0°) always sits at the handle's
// position and the other hues follow in circle order.
function anchorHueGradient(input, hueShift) {
    input.style.setProperty('--hue-rot', `${(360 - Number(hueShift) % 360) % 360}deg`);
}

// The id is read from the DOM at event time (not captured at creation),
// so the listeners survive the id renumbering that follows the display
// order (see renumberSynthIds).
function initVelocityRange(el) {
    const minInput = el.querySelector('.velocity-min');
    const maxInput = el.querySelector('.velocity-max');
    const minVal   = el.querySelector('.velocity-min-val');
    const maxVal   = el.querySelector('.velocity-max-val');
    const fill     = minInput.closest('.synth-range-track').querySelector('.synth-range-fill');

    function updateFill() {
        const max = 127;
        const s = Number(minInput.value) / max * 100;
        const e = Number(maxInput.value) / max * 100;
        fill.style.left  = `${s}%`;
        fill.style.width = `${e - s}%`;

        const atEnd = Number(minInput.value) >= Number(maxInput.value);
        minInput.style.zIndex = atEnd ? '3' : '2';
        maxInput.style.zIndex = atEnd ? '1' : '2';
    }

    function sendRange() {
        invoke('set_synth_velocity_range', {
            id: Number(el.dataset.synthId),
            velocityMin: Number(minInput.value),
            velocityMax: Number(maxInput.value),
        }).catch(err => console.error('Error in set_synth_velocity_range:', err));
    }

    minInput.addEventListener('input', () => {
        if (Number(minInput.value) > Number(maxInput.value)) minInput.value = maxInput.value;
        minVal.textContent = minInput.value;
        updateFill();
        sendRange();
    });

    maxInput.addEventListener('input', () => {
        if (Number(maxInput.value) < Number(minInput.value)) maxInput.value = minInput.value;
        maxVal.textContent = maxInput.value;
        updateFill();
        sendRange();
    });

    updateFill();
}

export async function onSynthPlayClick(id, el) {
    try {
        // Stopped: start (immediately or armed, per the launch quantization).
        // Armed or playing: stop — a second click cancels an armed launch.
        const state = await invoke('synth_playback_state', { id });
        if (state === 'stopped') {
            await startSynthPlayback(id, el);
        } else {
            await stopSynthPlayback(id, el);
        }
    } catch (err) {
        console.error('Error while toggling the synth playback:', err);
    }
    syncPlayAllButton();
}

// Updates the "play all" button's colour, icon and label from the synths'
// current state: green = none playing, orange = some, red = all. The click
// behaviour follows (see the play-all handler in main.js): green/orange
// start (or finish) the playback, red stops everything.
export function syncPlayAllButton() {
    const blocks = Array.from(synthListBody.querySelectorAll('.synth-block'));
    // An armed synth counts as started: the set is fully launched (or about
    // to be), so the button offers the stop-all affordance.
    const playing = blocks
        .filter(el => {
            const btn = el.querySelector('.synth-play');
            return btn.classList.contains('active') || btn.classList.contains('armed');
        }).length;
    const state = playAllStatus(blocks.length, playing);
    const allPlaying = state === 'active';

    playAllBtn.classList.toggle('active', allPlaying);
    playAllBtn.classList.toggle('selective', state === 'selective');
    playAllBtn.querySelector('.material-symbols-outlined').textContent = allPlaying ? 'pause' : 'play_arrow';
    playAllBtn.querySelector('.play-all-label').textContent = allPlaying
        ? t('synthList.stopAllLabel')
        : t('synthList.playAllLabel');
    playAllBtn.title = allPlaying
        ? t('synthList.playAllStop')
        : t('synthList.playAllStart');
    reservePlayAllWidth();
}

// Pins the button's width to its widest possible label so the pill no longer
// resizes when the state (and therefore the label) flips. Measured on the
// live button — same font, padding and icon — by swapping the two candidate
// strings synchronously, so nothing is painted in between. Re-run on every
// sync, which also picks up a locale change.
function reservePlayAllWidth() {
    const label = playAllBtn.querySelector('.play-all-label');
    const current = label.textContent;
    let widest = 0;
    for (const text of [t('synthList.playAllLabel'), t('synthList.stopAllLabel')]) {
        label.textContent = text;
        widest = Math.max(widest, playAllBtn.getBoundingClientRect().width);
    }
    label.textContent = current;
    if (widest > 0) playAllBtn.style.minWidth = `${Math.ceil(widest)}px`;
}

// CC 7 addresses the MIDI channel, not the synth: several synths sharing
// the same (port, channel) override each other's volume — the last
// setting sent wins. Flags the volume inputs and the channel selects of
// every synth in that case with the shared-channel warning style and
// tooltip.
export function updateVolumeSharedChannelWarnings() {
    const blocks = Array.from(synthDevices.querySelectorAll('.synth-block'));
    const counts = new Map();
    const keyOf = block => {
        const port = block.querySelector('.synth-midi-port')?.value;
        const channel = block.querySelector('.synth-channel')?.value;
        return `${port}:${channel}`;
    };
    blocks.forEach(block => {
        const key = keyOf(block);
        counts.set(key, (counts.get(key) || 0) + 1);
    });
    blocks.forEach(block => {
        const shared = counts.get(keyOf(block)) > 1;
        const input = block.querySelector('.synth-volume');
        if (input) {
            input.classList.toggle('shared-channel', shared);
            const key = shared ? 'synth.volumeSharedChannel' : 'synth.volume';
            input.dataset.i18nTitle = key;
            input.dataset.i18nAriaLabel = key;
            input.title = t(key);
            input.setAttribute('aria-label', t(key));
        }
        const channelSelect = block.querySelector('.synth-channel');
        if (channelSelect) {
            channelSelect.classList.toggle('shared-channel', shared);
            const key = shared ? 'synth.channelSharedChannel' : 'synth.channel';
            channelSelect.dataset.i18nTitle = key;
            channelSelect.dataset.i18nAriaLabel = key;
            channelSelect.title = t(key);
            channelSelect.setAttribute('aria-label', t(key));
        }
    });
}

// Channel volume learned from the MIDI input (CC 7 turned on the
// instrument): the backend has already updated the matching synths'
// state; refresh the volume field of every synth on that (port,
// channel), unless the user is currently editing it.
window.__TAURI__.event.listen('midi-volume', (event) => {
    const { port, channel, volume } = event.payload;
    synthDevices.querySelectorAll('.synth-block').forEach(block => {
        const blockPort = Number(block.querySelector('.synth-midi-port')?.value);
        const blockChannel = Number(block.querySelector('.synth-channel')?.value);
        if (blockPort !== port || blockChannel !== channel) return;
        const input = block.querySelector('.synth-volume');
        // While an LFO drives this synth's volume the backend pushes modulated
        // values, each mirrored back by this event: never let them overwrite
        // the base (the LFO reads it back every tick).
        const driven = isLfoDriving(lfoSynthVolumeKey(Number(block.dataset.synthId)));
        if (input && !driven && document.activeElement !== input) {
            input.value = String(volume);
        }
        syncSynthMuteButton(block);
        // The tab's volume bar reflects the learned volume even while
        // the field is being edited: it mirrors the backend state
        setTabVolumeBar(block._tab, volume);
    });
});

// Locks/unlocks the controls specific to a synth while it is playing
// (MIDI channel, mono/poly mode, and the step forward). Everything else
// (hue shift, R/G/B toggles, velocity, loop, highlight, zone selection...)
// remains editable on the fly while the synth is playing.
export function setSynthControlsLocked(el, locked) {
    el.querySelector('.synth-channel').disabled = locked;
    el.querySelector('.synth-midi-port').disabled = locked;
    el.querySelectorAll('.synth-mode-btn').forEach(btn => { btn.disabled = locked; });
    el.querySelector('.synth-step-forward').disabled = locked;
}

// Volume restored when unmuting a synth that was already at 0 (nothing was
// memorised): the usual value for a freshly created synth.
const DEFAULT_UNMUTE_VOLUME = 100;

// Reflects the mute state (volume 0) on the card's mute button: glyph,
// aria-pressed/aria-label and tooltip. The state is derived from the volume
// value, so it stays correct whatever set it — the button, the Alt+1-8
// shortcut, a manual edit, a CC 7 learned from the instrument, or a session
// load.
function syncSynthMuteButton(el) {
    const input = el?.querySelector('.synth-volume');
    const btn = el?.querySelector('.synth-mute');
    if (!input || !btn) return;
    const muted = input.value !== '' && Math.round(Number(input.value)) === 0;
    btn.querySelector('.material-symbols-outlined').textContent = muted ? 'volume_off' : 'volume_up';
    btn.setAttribute('aria-pressed', String(muted));
    const key = muted ? 'synth.unmute' : 'synth.mute';
    btn.dataset.i18nTitle = key;
    const label = t(key);
    btn.title = label;
    btn.setAttribute('aria-label', label);
}

// Toggles a synth's channel volume between zero and its previous value.
// Backs both the card's mute button and the Alt+1-8 shortcut: muting
// instantly sets the volume to 0, and unmuting returns to the memorised
// value (or DEFAULT_UNMUTE_VOLUME when the synth was already at 0). Reuses
// the card's own volume path by dispatching a `change` event, so the field,
// the tab's volume bar, the mute button and the backend (set_synth_volume →
// MIDI CC 7) all stay in sync.
export function toggleSynthMute(id) {
    const el = synthElementById(id);
    const input = el?.querySelector('.synth-volume');
    if (!input) return;
    const current = Math.round(Number(input.value));
    if (Number.isFinite(current) && current > 0) {
        el._preMuteVolume = current; // remember before muting
    }
    input.value = String(mutedVolume(current, el._preMuteVolume, DEFAULT_UNMUTE_VOLUME));
    input.dispatchEvent(new Event('change', { bubbles: true }));
}

// Starts several synths so they launch on the same tick: every synth is
// armed/started first, then the metronome is ensured once. When it was
// stopped, the armed synths are all in place before the metronome's first
// wake (beat 1), so they go together; when it already runs, they all launch
// on the next shared beat boundary. The resulting state — playing or armed —
// is pushed by the backend's `synth-state` event; on failure every synth is
// stopped again and the metronome released when nothing else plays.
// Synths with no selected pixel are dropped first: there is nothing to read,
// so they must not arm (nor start the metronome) — the backend refuses them
// too, this keeps the UI from blinking and locking their controls meanwhile.
export async function startSynthsPlayback(ids) {
    const startable = ids.filter(id => zonesPixelCount(synthHighlights.get(id)?.zones ?? []) > 0);
    if (startable.length === 0) {
        flashEmptySelection(ids);
        return;
    }
    cancelTransientTools(); // a running transport must not keep a tool armed
    try {
        for (const id of startable) await invoke('start_synth', { id });
        await hooks.ensureMetronomeStarted();
    } catch (err) {
        console.error('Error while starting the synths:', err);
        for (const id of startable) await invoke('stop_synth', { id }).catch(() => {});
        await hooks.stopMetronomeIfIdle();
    }
}

// Nothing to play: flash the selection summary of the cards that were asked
// to play, so a refusal never looks like a dead button. The rest timer is
// per element, so a second click restarts the animation.
const EMPTY_SELECTION_FLASH_MS = 900;
function flashEmptySelection(ids) {
    for (const id of ids) {
        const zonesVal = synthElementById(id)?.querySelector('.zones-val');
        if (!zonesVal) continue;
        zonesVal.classList.remove('flash');
        void zonesVal.offsetWidth; // restart the CSS animation
        zonesVal.classList.add('flash');
        clearTimeout(zonesVal._flashTimer);
        zonesVal._flashTimer = setTimeout(
            () => zonesVal.classList.remove('flash'), EMPTY_SELECTION_FLASH_MS);
    }
}

// Starts a single synth (immediately or armed, per the global launch
// quantization). The synth is started BEFORE the metronome is ensured: when
// nothing plays yet, the armed synth is in place before the metronome's
// first wake, so the launch lands on beat 1.
async function startSynthPlayback(id, el) {
    await startSynthsPlayback([id]);
}

// Stops a synth (cancelling an armed launch too). Even if the backend call
// fails (unknown id after a reload), the card is shown stopped: a synth the
// backend does not know cannot be playing. The card is updated right away so
// the idle probe below sees the new state before deciding to stop the
// metronome (the backend's `synth-state` event follows, idempotently).
export async function stopSynthPlayback(id, el) {
    await invoke('stop_synth', { id })
        .catch(err => console.error('Error while stopping the synth:', err));
    setSynthPlaying(id, false);
    clearPlayPatternStep(id);
    await hooks.stopMetronomeIfIdle();
    // Unlock this synth's controls
    setSynthControlsLocked(el, false);
    hooks.updateImageControlsLockState();
}

// Keeps the eye button's active state in sync with the actual highlight
// visibility, wherever that state is changed programmatically
// ---------- Tab drag & drop (stack reordering) ----------
// Reorders the synths by dragging a tab's handle. The tabs move live
// during the drag; on release the devices column is mirrored to the same
// order and the ids are renumbered to match it (1..N, top to bottom).
// Brings a synth's device card fully into the devices column's view.
// When the card isn't entirely visible, it is aligned with the top of
// the view (smooth scroll) — the clicked tab's synth then reads as the
// current head of the stack. No-op when the card is already fully
// visible.
function scrollSynthCardIntoView(el) {
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const view = synthDevices.getBoundingClientRect();
    const topInView = rect.top - view.top; // < 0: cut above, > 0: below or cut
    const fullyVisible = topInView >= 0 && rect.bottom <= view.bottom;
    if (fullyVisible) return;
    synthDevices.scrollBy({ top: topInView, behavior: 'smooth' });
}

function initTabDrag(tab, el) {
    const handle = tab.querySelector('.synth-tab-drag-handle');

    let drag = null; // { pointerId, grabOffset } while dragging

    // Releasing a press on the tab — a simple click on its body or on its
    // drag handle, or the drop of a drag — expands the paired card (and
    // collapses the previously active one). The play button keeps its own
    // role.
    tab.addEventListener('pointerup', (e) => {
        if (e.button !== 0) return;
        if (e.target.closest('.synth-tab-play')) return;
        setActiveSynth(Number(el.dataset.synthId));
    });

    handle.addEventListener('pointerdown', (e) => {
        // Nothing to reorder with less than two tabs
        if (e.button !== 0) return;
        if (synthTabs.querySelectorAll('.synth-tab').length < 2) return;

        e.preventDefault();
        handle.setPointerCapture(e.pointerId);
        const rect = tab.getBoundingClientRect();
        drag = {
            pointerId: e.pointerId,
            grabOffset: e.clientY - rect.top, // pointer's position inside the tab
            dy: 0,                           // current vertical translation
        };
        tab.classList.add('dragging');
    });

    handle.addEventListener('pointermove', (e) => {
        if (!drag || e.pointerId !== drag.pointerId) return;

        // Live reorder: when the dragged tab's visual center crosses a
        // neighbor's center, swap their DOM positions
        const center = tab.getBoundingClientRect().top + tab.offsetHeight / 2;
        const prev = tab.previousElementSibling;
        const next = tab.nextElementSibling;
        if (prev) {
            const prevCenter = prev.getBoundingClientRect().top + prev.offsetHeight / 2;
            if (center < prevCenter) synthTabs.insertBefore(tab, prev);
        }
        if (next) {
            const nextCenter = next.getBoundingClientRect().top + next.offsetHeight / 2;
            if (center > nextCenter) synthTabs.insertBefore(tab, next.nextSibling);
        }

        // The tab follows the pointer: the translation is recomputed
        // against the (possibly swapped) layout position on every move
        const layoutTop = tab.getBoundingClientRect().top - drag.dy;
        drag.dy = e.clientY - drag.grabOffset - layoutTop;
        tab.style.transform = `translateY(${drag.dy}px)`;
    });

    const finish = (e) => {
        if (!drag || (e && e.pointerId !== drag.pointerId)) return;
        drag = null;
        tab.classList.remove('dragging');
        tab.style.transform = '';

        // Mirror the final tab order into the devices column, then
        // renumber the ids to match the display order. The order is read
        // before the renumbering changes the datasets.
        const order = Array.from(synthTabs.querySelectorAll('.synth-tab'))
            .map(t => Number(t.dataset.synthId));
        for (const id of order) {
            const block = synthElementById(id);
            if (block) synthDevices.appendChild(block);
        }

        // The reorder may have left the dragged synth's card off-view:
        // bring it back to the top of the view. The DOM positions are
        // already final here; the renumbering below doesn't move
        // anything visually.
        scrollSynthCardIntoView(el);

        appEvents.emit('session-dirty');
        renumberSynthIds().catch(err => console.error('Error in set_synth_order:', err));
    };

    handle.addEventListener('pointerup', finish);
    handle.addEventListener('pointercancel', finish);
}

// ---------- Id renumbering ----------
// Keeps the synth ids coherent with the stack's display order (the DOM
// order): after every change in the stack's composition, the ids are
// reassigned 1..N from top to bottom. A synth's id is thus always its
// position in the stack — the stable number an external MIDI controller
// will address it by. No-op when the ids already match the display order.
//
// Invariant: every structural caller (synth added, removed, reordered,
// document/session loaded) resets the undo history itself — the early return
// below deliberately keeps it, so a plain resync cannot wipe a user's undo
// stack. Do not move that reset here.
export async function renumberSynthIds() {
    const blocks = Array.from(synthListBody.querySelectorAll('.synth-block'));
    const order = blocks.map(el => Number(el.dataset.synthId));
    if (order.length === 0) return;
    if (order.every((id, i) => id === i + 1)) {
        // The ids already match the display order, but the stack may have
        // been reordered (or a caller needs the id-keyed listeners to
        // re-normalize their order): keep the composition notification
        // consistent so the scenes, mirror and effect panel resync too.
        appEvents.emit('synth-list-changed');
        return;
    }

    await invoke('set_synth_order', { order });

    // Re-key every id-keyed state following the same renumbering
    const rekey = (map) => {
        const snapshot = new Map(map);
        map.clear();
        order.forEach((oldId, i) => {
            const value = snapshot.get(oldId);
            if (value !== undefined) map.set(i + 1, value);
        });
    };
    rekey(synthColors);
    rekey(synthCursors);
    rekey(synthCursorGrid);
    rekey(synthCursorMuted);
    rekey(synthHighlights);
    rekey(synthNames);
    rekey(synthDisplayNumbers);
    // The effect's excluded ids follow the same renumbering
    const excludedSnapshot = new Set(synthEffectExcluded);
    synthEffectExcluded.clear();
    order.forEach((oldId, i) => {
        if (excludedSnapshot.has(oldId)) synthEffectExcluded.add(i + 1);
    });

    // The active synth follows the same renumbering (its .active class
    // stays on the same DOM element; only the tracked id changes)
    if (activeSynthId !== null) {
        const activeIndex = order.indexOf(activeSynthId);
        activeSynthId = activeIndex >= 0 ? activeIndex + 1 : null;
    }

    blocks.forEach((el, i) => {
        const oldId = order[i];
        const newId = i + 1;
        el._setSynthId(newId); // update the id captured by the listeners
        el.dataset.synthId = newId;
        // Default titles follow the new id; custom names are unchanged
        el.querySelector('.synth-title-label').textContent = synthDisplayName(newId);
        // The paired tab follows the same renumbering
        const tab = el._tab;
        if (tab) {
            tab.dataset.synthId = newId;
            tab.title = synthDisplayName(newId);
        }
        // Re-target an armed zone-picking mode, if any
        remapZonePickIds(oldId, newId);
        // The LFO hue-shift target follows the id
        renameLfoTarget(lfoSynthHueKey(oldId), lfoSynthHueKey(newId));
        // The LFO channel-volume target follows the id too
        renameLfoTarget(lfoSynthVolumeKey(oldId), lfoSynthVolumeKey(newId));
    });

    // Scene memberships follow the same renumbering (old id -> new
    // position). The scenes module re-keys its id lists from this order.
    appEvents.emit('synth-ids-renumbered', { order });

    // The highlight follows the ids too (its button reads the id from the
    // card, which is up to date at this point).
    rekeyHighlights(order);

    // Ids changed: any stored history would target stale ids, so start over
    resetHistory();

    // Composition or ids changed: the effect panel's checkbox row and the
    // mirror's pushed synth selection follow (main.js forwards this to
    // both).
    appEvents.emit('synth-list-changed');
}

// Double-click confirmation for synth removal: only one remove button can
const SYNTH_REMOVE_CONFIRM_DELAY_MS = 3000;
let armedSynthRemoveBtn = null;
let armedSynthRemoveTimer = null;

function resetSynthRemoveConfirm() {
    if (armedSynthRemoveTimer) {
        clearTimeout(armedSynthRemoveTimer);
        armedSynthRemoveTimer = null;
    }
    if (armedSynthRemoveBtn) {
        armedSynthRemoveBtn.classList.remove('confirm-pending');
        armedSynthRemoveBtn.title = t('synth.remove');
        armedSynthRemoveBtn.querySelector('.material-symbols-outlined').textContent = 'close';
        armedSynthRemoveBtn = null;
    }
}

// Cancels every transient tool: an armed zone-picking mode and a pending
// synth-removal confirmation. Called whenever the context changes (new
// synth, modal, Escape, window blur, playback start, session load) so a
// tool left armed on one element can never act on another by accident.
export function cancelTransientTools() {
    cancelZonePicking();
    cancelGridNoteInfo();
    resetSynthRemoveConfirm();
}

async function onSynthRemoveClick(id, el) {
    const btn = el.querySelector('.synth-remove');

    // First click: arm the confirmation (red state) and wait up to 3 s.
    // A second click within the window performs the removal; without it,
    // the button silently reverts to its initial state.
    if (btn !== armedSynthRemoveBtn) {
        resetSynthRemoveConfirm();
        armedSynthRemoveBtn = btn;
        btn.classList.add('confirm-pending');
        btn.title = t('synth.removeConfirm');
        btn.querySelector('.material-symbols-outlined').textContent = 'delete';
        armedSynthRemoveTimer = setTimeout(resetSynthRemoveConfirm, SYNTH_REMOVE_CONFIRM_DELAY_MS);
        return;
    }

    // Confirmation click: disarm, then actually remove
    resetSynthRemoveConfirm();
    appEvents.emit('session-dirty');
    // remove_synth releases the synth's notes itself
    try {
        await invoke('remove_synth', { id });
    } catch (err) {
        console.error('Error in remove_synth:', err);
        return;
    }

    if (isZonePickingId(id)) cancelZonePicking();
    // The hover-note mode is per synth too: left armed, it would keep reading
    // the note of a detached card and leave the overlay interactive.
    if (gridNoteState.id === id) cancelGridNoteInfo();

    onSynthRemoved(id); // drops its highlight, if it had one
    eraseSynthCursor(id);
    // The dropped display number only cleans the map: the number itself
    // stays retired (the backend counter never reuses it)
    removeSynthFromRegistry(id);
    unregisterLfoTarget(lfoSynthHueKey(id)); // drops the target, assignment and button
    unregisterLfoTarget(lfoSynthVolumeKey(id)); // same for the volume target

    // Neighbours captured before detaching the card: the synth just above
    // is preferred, the one just below is the fallback (removed card was
    // at the top of the list).
    const findSibling = (prop) => {
        let s = el[prop];
        while (s && !s.classList.contains('synth-block')) s = s[prop];
        return s;
    };
    const neighbour = findSibling('previousElementSibling') ?? findSibling('nextElementSibling');

    el._tab?.remove();
    el.remove();

    // If the removed synth was the expanded one, expand the nearest
    // remaining neighbour above it (before renumbering, which remaps
    // the tracked id).
    if (activeSynthId === id) {
        if (neighbour) setActiveSynth(Number(neighbour.dataset.synthId));
        else activeSynthId = null;
    }

    await renumberSynthIds().catch(err => console.error('Error in set_synth_order:', err));
    redrawAllHighlights();
    updateVolumeSharedChannelWarnings();

    if (synthListBody.querySelectorAll('.synth-block').length === 0) {
        placeholder.classList.remove('hidden');
    }
    // Composition changed: emit even when the renumbering above was a
    // no-op (removing the bottom synth leaves ids already sequential)
    // — main.js resyncs the effect panel and pushes the pruned synth
    // selection to the mirror. The renumbering itself emits too; both
    // are idempotent on the receiving side.
    appEvents.emit('synth-list-changed');
    syncPlayAllButton();
    await hooks.stopMetronomeIfIdle();
    hooks.updateImageControlsLockState();
}