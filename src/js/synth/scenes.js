// Scenes panel: creation, toggles, drag-to-reorder, deletion and launch.
// The data model and its invariants live in scenes-model.js (pure); this
// module owns the DOM and talks to the backend through the same playback
// mechanism as the synth cards: one grouped `launch_scene` call so the
// selected synths are all armed before the next quantization boundary.
//
// The launch is quantized by the backend (global Off / Beat / Bar). On a
// scene change the synths that leave the scene keep playing until the same
// boundary before they stop, so a beat or bar is never cut.

import { t, applyTranslations } from '../core/i18n.js';
import { getTemplate } from '../core/templates.js';
import { appEvents, synthColors, synthDisplayNumbers } from '../core/state.js';
import { setSynthControlsLocked, syncPlayAllButton, cancelTransientTools } from './cards.js';
import { setSynthPlaying, synthDisplayName, synthElementById } from './model.js';
import {
    addScene, dedupeEmptyScenes, isEmptyScene, pruneScenes, rekeyScenes,
    removeScene, sceneEngagedPhase, sceneExclusiveIds, sceneLaunchPlan,
    sceneSynthIdsFromPlayback, scenesFromSession, scenesToSession,
    toggleSceneSynth,
} from './scenes-model.js';

// Deferred so importing this module does not touch the Tauri globals.
const invoke = (...args) => window.__TAURI__.core.invoke(...args);

let scenes = [];
let scenesList = null;
let scenesPanel = null;
let scenesToggleBtn = null;
let addSceneBtn = null;
let synthListBody = null;
let scenesCollapsed = false;

const SCENES_COLLAPSED_KEY = 'wysiwyl.scenesCollapsed';

// Scenes that have been launched and still have at least one sounding synth.
// Keyed by the scene's stable frontend uid, so a list edit/renumbering keeps
// the highlight. `seenActive` distinguishes a launch still waiting for its
// first event from a scene whose last synth just stopped.
const engagedScenes = new Map(); // uid → { seenActive: boolean }

// Cross-domain hooks injected by main.js: the metronome and the image lock
// are owned there, exactly like the synth cards' hooks.
let hooks = {
    ensureMetronomeStarted: async () => {},
    stopMetronomeIfIdle: async () => {},
    updateImageControlsLockState: () => {},
};

function liveSynthIds() {
    return Array.from(synthListBody?.querySelectorAll('.synth-block') || [])
        .map(el => Number(el.dataset.synthId));
}

function synthEntries() {
    return Array.from(synthListBody?.querySelectorAll('.synth-block') || []).map(el => {
        const id = Number(el.dataset.synthId);
        const play = el.querySelector('.synth-play');
        const playbackState = play?.classList.contains('active')
            ? 'playing'
            : (play?.classList.contains('armed') ? 'armed' : 'stopped');
        return {
            id,
            el,
            playbackState,
            playing: playbackState !== 'stopped',
            name: synthDisplayName(id),
            number: synthDisplayNumbers.get(id) ?? id,
            color: synthColors.get(id) || '#888888',
        };
    });
}

function markDirty() {
    appEvents.emit('session-dirty');
}

// Collapse/expand is a display preference, persisted like the synth info
// section's: the rows are hidden, the header (toggle, title, add) stays.
function applyScenesCollapsed() {
    if (!scenesPanel || !scenesToggleBtn) return;
    scenesPanel.classList.toggle('collapsed', scenesCollapsed);
    scenesToggleBtn.setAttribute('aria-expanded', String(!scenesCollapsed));
    const icon = scenesToggleBtn.querySelector('.material-symbols-outlined');
    if (icon) icon.textContent = scenesCollapsed ? 'expand_more' : 'expand_less';
    const key = scenesCollapsed ? 'scenes.expand' : 'scenes.collapse';
    scenesToggleBtn.dataset.i18nTitle = key;
    scenesToggleBtn.dataset.i18nAriaLabel = key;
    const label = t(key);
    scenesToggleBtn.title = label;
    scenesToggleBtn.setAttribute('aria-label', label);
}

function setScenesCollapsed(value, { persist = true } = {}) {
    scenesCollapsed = !!value;
    if (persist && typeof localStorage !== 'undefined') {
        localStorage.setItem(SCENES_COLLAPSED_KEY, scenesCollapsed ? '1' : '0');
    }
    applyScenesCollapsed();
}

// ---- Rendering ---------------------------------------------------------

function createSceneToggle(scene, sceneIndex, synth) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'scene-synth-toggle';
    btn.style.setProperty('--scene-synth-color', synth.color);
    const selected = scene.synthIds.includes(synth.id);
    btn.classList.toggle('active', selected);
    btn.setAttribute('aria-pressed', String(selected));

    const dot = document.createElement('span');
    dot.className = 'scene-synth-dot';
    dot.setAttribute('aria-hidden', 'true');
    const label = document.createElement('span');
    label.className = 'scene-synth-label';
    label.textContent = String(synth.number);
    btn.append(dot, label);

    const number = sceneIndex + 1;
    const labelText = selected
        ? t('scenes.excludeSynth', { name: synth.name, number })
        : t('scenes.includeSynth', { name: synth.name, number });
    btn.title = labelText;
    btn.setAttribute('aria-label', labelText);

    btn.addEventListener('click', () => {
        const index = scenes.indexOf(scene);
        if (index < 0) return;
        const next = scenes.slice();
        next[index] = toggleSceneSynth(scene, synth.id, liveSynthIds());
        // If this toggle emptied the scene while another empty scene exists,
        // keep this row (the one just edited) as the single empty scene.
        scenes = dedupeEmptyScenes(next, index);
        markDirty();
        renderScenes();
    });
    return btn;
}

function sceneByUid(uid) {
    return scenes.find(scene => scene.uid === uid);
}

// Ids a scene still owns after the scenes launched later. Shared synths are
// removed from older scenes: they keep playing, but for the newer scene.
function exclusiveIdsFor(uid) {
    const order = [...engagedScenes.keys()];
    const index = order.indexOf(uid);
    if (index < 0) return [];
    const scene = sceneByUid(uid);
    if (!scene) return [];
    const laterScenes = order.slice(index + 1)
        .map(sceneByUid)
        .filter(Boolean);
    return sceneExclusiveIds(scene, laterScenes);
}

// Drops the engaged entries a newer launch made obsolete: a scene whose
// remaining synths all belong to a later engaged scene is fully superseded,
// and one whose last owned synth really stopped (its launch is no longer in
// flight) is over. Bookkeeping only — run before a render so the state read
// by applySceneState never mutates the map it reads.
function pruneSupersededScenes(synths) {
    for (const [uid, info] of [...engagedScenes]) {
        const scene = sceneByUid(uid);
        const exclusiveIds = scene ? exclusiveIdsFor(uid) : [];
        if (!scene || exclusiveIds.length === 0) {
            engagedScenes.delete(uid);
            continue;
        }
        if (sceneEngagedPhase(scene, synths, exclusiveIds) !== 'idle') {
            info.seenActive = true;
            continue;
        }
        // Idle: either the launch is still in flight (its synth-state events
        // have not reached the cards yet — keep the armed highlight) or the
        // scene is really over.
        if (info.seenActive) engagedScenes.delete(uid);
    }
}

// Reflects the scene's playback state on its row and Play/Stop button, like
// the synth play buttons: red pause while the scene plays, amber while its
// launch is armed, green play when idle. A launched scene stays highlighted
// until its own (non-shared) synths are really stopped; once every remaining
// synth belongs to a newer scene it is immediately superseded.
function applySceneState(row, scene, synths) {
    let state = 'idle';
    const info = engagedScenes.get(scene.uid);
    if (info) {
        const exclusiveIds = exclusiveIdsFor(scene.uid);
        if (exclusiveIds.length > 0) {
            const phase = sceneEngagedPhase(scene, synths, exclusiveIds);
            if (phase !== 'idle') state = phase;
            else if (!info.seenActive) state = 'armed'; // launch still in flight
        }
    }

    row.classList.toggle('playing', state === 'playing');
    row.classList.toggle('armed', state === 'armed');

    const play = row.querySelector('.scene-play');
    const number = Number(row.dataset.sceneIndex) + 1;
    const playing = state === 'playing';
    const armed = state === 'armed';
    play.classList.toggle('active', playing);
    play.classList.toggle('armed', armed);
    if (!armed) play.classList.remove('pulse');
    play.setAttribute('aria-pressed', String(state !== 'idle'));
    const icon = play.querySelector('.material-symbols-outlined');
    if (icon) icon.textContent = playing ? 'pause' : 'play_arrow';

    const key = playing ? 'scenes.stop' : (armed ? 'scenes.cancel' : 'scenes.play');
    const label = t(key, { number });
    play.title = label;
    play.setAttribute('aria-label', label);
}

function refreshSceneStates() {
    if (!scenesList) return;
    pruneEngagedScenes();
    const synths = synthEntries();
    pruneSupersededScenes(synths);
    scenesList.querySelectorAll('.scene-row').forEach(row => {
        if (row._scene) applySceneState(row, row._scene, synths);
    });
}

function createSceneRow(scene, index, synths) {
    const row = getTemplate('scene-row');
    row._scene = scene;
    row.dataset.sceneIndex = String(index);
    row.classList.toggle('empty', isEmptyScene(scene));
    const number = index + 1;
    row.setAttribute('aria-label', t('scenes.label', { number }));

    const play = row.querySelector('.scene-play');
    play.addEventListener('click', () => {
        // Engaged: the button is the scene's stop/cancel affordance, like a
        // synth's play button. Idle: it launches the scene.
        if (engagedScenes.has(scene.uid)) stopScene(scene);
        else launchScene(scene);
    });

    const remove = row.querySelector('.scene-remove');
    const removeLabel = t('scenes.remove', { number });
    remove.title = removeLabel;
    remove.setAttribute('aria-label', removeLabel);
    remove.addEventListener('click', () => {
        const current = scenes.indexOf(scene);
        if (current < 0) return;
        scenes = removeScene(scenes, current);
        markDirty();
        renderScenes();
    });

    const handle = row.querySelector('.scene-drag-handle');
    const handleLabel = t('scenes.dragHandle', { number });
    handle.title = handleLabel;
    handle.setAttribute('aria-label', handleLabel);
    initSceneDrag(row);

    const slot = row.querySelector('.scene-synths');
    if (synths.length === 0) {
        const empty = document.createElement('span');
        empty.className = 'scene-no-synths text-muted italic';
        empty.textContent = t('scenes.noSynths');
        slot.append(empty);
    } else {
        slot.append(...synths.map(synth => createSceneToggle(scene, index, synth)));
    }

    // The row has no static data-i18n text of its own (the numbered labels
    // above depend on its position); applying translations here keeps the
    // template's own accessibility attributes in sync if it grows any.
    applyTranslations(row);
    applySceneState(row, scene, synths);
    return row;
}

function pruneEngagedScenes() {
    const liveUids = new Set(scenes.map(scene => scene.uid));
    for (const uid of [...engagedScenes.keys()]) {
        if (!liveUids.has(uid)) engagedScenes.delete(uid);
    }
}

function renderScenes() {
    if (!scenesList) return;
    pruneEngagedScenes();
    const synths = synthEntries();
    pruneSupersededScenes(synths);
    scenesList.replaceChildren(...scenes.map((scene, index) => createSceneRow(scene, index, synths)));
}

// ---- Actions -----------------------------------------------------------

function addSceneFromPlayback() {
    const ids = sceneSynthIdsFromPlayback(synthEntries());
    const next = addScene(scenes, ids, liveSynthIds());
    if (next === scenes) {
        // Only one empty scene is allowed: bring the existing one into view
        // instead of creating a duplicate.
        scenesList.querySelector('.scene-row.empty')?.scrollIntoView({ block: 'nearest' });
        return;
    }
    scenes = next;
    // A new scene should be visible even if the panel was collapsed.
    setScenesCollapsed(false);
    markDirty();
    renderScenes();
    const rows = scenesList.querySelectorAll('.scene-row');
    rows[rows.length - 1]?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
}

// One grouped backend call: the selected ids are armed together, every other
// synth leaves the scene (quantized stop for the ones still playing).
function reflectStopped(stopped) {
    // Immediate stops are reflected right away: the metronome idle probe
    // reads the cards, and the backend event alone arrives later.
    for (const id of stopped) {
        setSynthPlaying(id, false);
        const el = synthElementById(id);
        if (el) setSynthControlsLocked(el, false);
    }
    if (stopped.length > 0) {
        syncPlayAllButton();
        hooks.updateImageControlsLockState();
    }
}

async function applySceneLaunch(ids) {
    cancelTransientTools(); // a running transport must not keep a tool armed
    try {
        // One backend call arms every selected synth under a single lock and
        // stops (or schedules the stop of) every unselected one. This is the
        // only way to keep a grouped launch on the same quantization tick.
        // Only the selected ids are sent: the backend derives the unselected
        // ones from its own stack, so a stale scene id can never stop a synth
        // by surprise.
        const result = await invoke('launch_scene', { ids });
        const started = Array.isArray(result?.started) ? result.started : [];
        const stopped = Array.isArray(result?.stopped) ? result.stopped : [];
        const stopPending = Array.isArray(result?.stop_pending) ? result.stop_pending : [];

        reflectStopped(stopped);

        if (started.length > 0) {
            await hooks.ensureMetronomeStarted();
        } else if (stopPending.length === 0) {
            // No deferred stop needs the metronome: stop it if nothing else
            // is playing (an already-playing selected synth is left alone).
            await hooks.stopMetronomeIfIdle();
        }
        // With deferred stops the metronome keeps running; each synth emits
        // `synth-stopped` at its boundary and main.js stops the metronome
        // once the last one is gone.
        return result;
    } catch (err) {
        console.error('Error while launching the scene:', err);
        return null;
    }
}

// Stops only the scene's own synths, with the same quantization as a scene
// change (armed synths cancel at once, playing ones finish the current
// beat/bar). Other synths, including those of another engaged scene, are left
// untouched.
async function applySceneStop(ids) {
    cancelTransientTools();
    try {
        const result = await invoke('stop_scene', { ids });
        const stopped = Array.isArray(result?.stopped) ? result.stopped : [];
        const stopPending = Array.isArray(result?.stop_pending) ? result.stop_pending : [];
        reflectStopped(stopped);
        if (stopPending.length === 0) await hooks.stopMetronomeIfIdle();
        return result;
    } catch (err) {
        console.error('Error while stopping the scene:', err);
        return null;
    }
}

async function launchScene(scene) {
    const plan = sceneLaunchPlan(scene, liveSynthIds());
    const result = await applySceneLaunch(plan.startIds);
    if (!result) return;

    const liveIds = new Set(liveSynthIds());
    const selectedLive = scene.synthIds.filter(id => liveIds.has(id));
    if (selectedLive.length === 0) return;

    const started = Array.isArray(result.started) ? result.started.length : 0;
    const anyActive = synthEntries().some(entry =>
        scene.synthIds.includes(entry.id) && entry.playbackState !== 'stopped');
    // `started` covers the armed synths before their `synth-state` events
    // reach the cards: the row immediately shows the armed highlight.
    if (started === 0 && !anyActive) return;
    // Re-insert so this scene becomes the latest engaged one: scenes
    // launched after it will supersede its shared synths.
    engagedScenes.delete(scene.uid);
    engagedScenes.set(scene.uid, { seenActive: anyActive });
    refreshSceneStates();
}

async function stopScene(scene) {
    const liveIds = new Set(liveSynthIds());
    // A superseded scene stops only its exclusive synths: shared synths now
    // belong to the newer scene and must keep playing. The latest scene owns
    // its full selection.
    const ids = exclusiveIdsFor(scene.uid).filter(id => liveIds.has(id));
    if (ids.length === 0) {
        engagedScenes.delete(scene.uid);
        refreshSceneStates();
        return;
    }

    const result = await applySceneStop(ids);
    if (!result) return;
    const stopPending = Array.isArray(result.stop_pending) ? result.stop_pending : [];
    if (stopPending.length === 0) {
        engagedScenes.delete(scene.uid);
    } else {
        const info = engagedScenes.get(scene.uid) || { seenActive: true };
        info.seenActive = true;
        engagedScenes.set(scene.uid, info);
    }
    refreshSceneStates();
}

// ---- Drag & drop reordering --------------------------------------------

function initSceneDrag(row) {
    const handle = row.querySelector('.scene-drag-handle');
    let drag = null;

    handle.addEventListener('pointerdown', (e) => {
        if (e.button !== 0) return;
        if (scenesList.querySelectorAll('.scene-row').length < 2) return;
        e.preventDefault();
        handle.setPointerCapture(e.pointerId);
        const rect = row.getBoundingClientRect();
        drag = {
            pointerId: e.pointerId,
            grabOffset: e.clientY - rect.top,
            dy: 0,
            moved: false,
        };
        row.classList.add('dragging');
    });

    handle.addEventListener('pointermove', (e) => {
        if (!drag || e.pointerId !== drag.pointerId) return;

        // Live swap, like the synth tabs: the dragged row crosses a
        // neighbour's center, the two swap their DOM positions.
        const center = row.getBoundingClientRect().top + row.offsetHeight / 2;
        const prev = row.previousElementSibling;
        const next = row.nextElementSibling;
        if (prev && center < prev.getBoundingClientRect().top + prev.offsetHeight / 2) {
            scenesList.insertBefore(row, prev);
            drag.moved = true;
        }
        if (next && center > next.getBoundingClientRect().top + next.offsetHeight / 2) {
            scenesList.insertBefore(row, next.nextSibling);
            drag.moved = true;
        }

        const layoutTop = row.getBoundingClientRect().top - drag.dy;
        drag.dy = e.clientY - drag.grabOffset - layoutTop;
        row.style.transform = `translateY(${drag.dy}px)`;
    });

    const finish = (e) => {
        if (!drag || (e && e.pointerId !== drag.pointerId)) return;
        const moved = drag.moved;
        drag = null;
        row.classList.remove('dragging');
        row.style.transform = '';
        if (!moved) return;

        const ordered = Array.from(scenesList.querySelectorAll('.scene-row'))
            .map(el => el._scene)
            .filter(Boolean);
        // Fall back to the model helper when the DOM order is unusable:
        // the two paths produce the same result, the DOM one keeps the drop
        // position under the pointer.
        scenes = ordered.length === scenes.length ? ordered : scenes;
        markDirty();
        renderScenes();
    };

    handle.addEventListener('pointerup', finish);
    handle.addEventListener('pointercancel', finish);
}

// ---- Synth list events -------------------------------------------------

function handleSynthIdsRenumbered({ order } = {}) {
    if (!Array.isArray(order) || order.length === 0) return;
    scenes = dedupeEmptyScenes(rekeyScenes(scenes, order));
    renderScenes();
}

function handleSynthListChanged() {
    // Pruning also reorders every membership by the current live order, so
    // the toggles of each scene always follow the synth-tabs after a drag.
    scenes = dedupeEmptyScenes(pruneScenes(scenes, liveSynthIds()));
    renderScenes();
}

// ---- Public API --------------------------------------------------------

export function initScenes(injected = {}) {
    hooks = { ...hooks, ...injected };
    scenesList = document.querySelector('#scenes-list');
    scenesPanel = document.querySelector('#scenes-panel');
    scenesToggleBtn = document.querySelector('#scenes-toggle-btn');
    addSceneBtn = document.querySelector('#add-scene-btn');
    synthListBody = document.querySelector('.synth-list-body');
    if (!scenesList || !scenesPanel || !scenesToggleBtn || !addSceneBtn || !synthListBody) return;

    const storedCollapsed = typeof localStorage !== 'undefined'
        ? localStorage.getItem(SCENES_COLLAPSED_KEY)
        : null;
    setScenesCollapsed(storedCollapsed === '1', { persist: false });

    scenesToggleBtn.addEventListener('click', () => setScenesCollapsed(!scenesCollapsed));
    addSceneBtn.addEventListener('click', addSceneFromPlayback);
    appEvents.on('synth-list-changed', handleSynthListChanged);
    appEvents.on('synth-ids-renumbered', handleSynthIdsRenumbered);
    appEvents.on('play-state-changed', refreshSceneStates);
    window.addEventListener('locale-changed', () => {
        renderScenes();
        applyScenesCollapsed();
    });
    renderScenes();
}

export function resetScenes() {
    scenes = [];
    engagedScenes.clear();
    renderScenes();
}

export function restoreScenes(raw) {
    scenes = dedupeEmptyScenes(scenesFromSession(raw, liveSynthIds()));
    engagedScenes.clear();
    renderScenes();
}

export function getScenesSession() {
    return { scenes: scenesToSession(scenes) };
}
