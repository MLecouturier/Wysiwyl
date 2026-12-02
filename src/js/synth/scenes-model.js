// Scenes: ordered combinations of synthesizers. A scene only stores the
// ids of the synths that belong to it; the order of the scenes themselves
// is the order of the array. Pure helpers only (no DOM, no Tauri), so the
// invariants can be unit tested from Node.
//
// Synth ids are stack positions (renumbered by renumberSynthIds), hence
// rekeyScenes(): the scene memberships follow the same remapping as the
// other id-keyed frontend state. Ids are kept in the current display order
// so a scene is deterministic whatever order its toggles were clicked in.

function toId(value) {
    const id = Number(value);
    return Number.isInteger(id) && id > 0 ? id : null;
}

// Stable frontend identity of a scene, used to track the scenes that are
// still sounding across list edits/renumbering. It is deliberately
// non-enumerable: the session payload only carries `synth_ids`, and the
// pure-model tests compare the visible scene shape.
let nextSceneUid = 1;

function createSceneObject(synthIds, liveIds, uid) {
    const scene = { synthIds: normalizeSceneSynthIds(synthIds, liveIds) };
    Object.defineProperty(scene, 'uid', {
        value: uid ?? nextSceneUid++,
        enumerable: false,
    });
    return scene;
}

// Normalizes a list of synth ids: drops invalid values and duplicates, and
// orders the result by `liveIds` when provided (a scene's memberships then
// always follow the synth stack). Without `liveIds` the ascending id order
// is used, which keeps the pure helpers usable without a DOM.
export function normalizeSceneSynthIds(ids, liveIds = null) {
    const values = Array.isArray(ids) ? ids.map(toId).filter(id => id !== null) : [];
    const selected = new Set(values);
    if (Array.isArray(liveIds)) {
        return liveIds
            .map(toId)
            .filter(id => id !== null && selected.has(id));
    }
    return [...selected].sort((a, b) => a - b);
}

export function createScene(synthIds = [], liveIds = null, uid = null) {
    return createSceneObject(synthIds, liveIds, uid);
}

export function isEmptyScene(scene) {
    return !scene || !Array.isArray(scene.synthIds) || scene.synthIds.length === 0;
}

export function hasEmptyScene(scenes) {
    return scenes.some(isEmptyScene);
}

// Selected synth ids from the current playback state: the entries are in
// stack order, `playing` covers both playing and armed synths (an armed
// synth has been started and is about to play).
export function sceneSynthIdsFromPlayback(entries) {
    const ids = entries
        .filter(entry => entry && entry.playing)
        .map(entry => toId(entry.id))
        .filter(id => id !== null);
    return [...new Set(ids)];
}

// Adds or removes one synth from a scene, keeping the memberships in stack
// order.
export function toggleSceneSynth(scene, id, liveIds = null) {
    const target = toId(id);
    if (target === null) return scene;
    const selected = new Set(scene?.synthIds || []);
    if (selected.has(target)) selected.delete(target);
    else selected.add(target);
    return createScene([...selected], liveIds, scene?.uid);
}

// Appends a scene. A second empty scene is never created: when the new
// scene would be empty and one already exists, the list is returned
// unchanged (the caller can then bring the existing empty scene into view).
export function addScene(scenes, synthIds, liveIds = null) {
    const scene = createScene(synthIds, liveIds);
    if (isEmptyScene(scene) && hasEmptyScene(scenes)) return scenes;
    return [...scenes, scene];
}

export function removeScene(scenes, index) {
    if (!Number.isInteger(index) || index < 0 || index >= scenes.length) return scenes;
    return scenes.filter((_, i) => i !== index);
}

// Moves a scene to another position (drag & drop). Out-of-range targets are
// clamped, like a drop at either end of the list.
export function moveScene(scenes, from, to) {
    if (!Number.isInteger(from) || from < 0 || from >= scenes.length) return scenes;
    const target = Math.max(0, Math.min(scenes.length - 1, Number(to)));
    if (!Number.isInteger(target) || target === from) return scenes;
    const next = scenes.slice();
    const [moved] = next.splice(from, 1);
    next.splice(target, 0, moved);
    return next;
}

// Keeps at most one empty scene. `preferredIndex` preserves the row the
// user is currently editing when it became empty; otherwise the first
// empty scene in the list is kept.
export function dedupeEmptyScenes(scenes, preferredIndex = null) {
    const empties = scenes
        .map((scene, index) => (isEmptyScene(scene) ? index : -1))
        .filter(index => index >= 0);
    if (empties.length <= 1) return scenes;
    const keep = empties.includes(preferredIndex) ? preferredIndex : empties[0];
    return scenes.filter((scene, index) => !isEmptyScene(scene) || index === keep);
}

// Drops the memberships of synths that no longer exist.
export function pruneScenes(scenes, liveIds) {
    return scenes.map(scene => createScene(scene.synthIds, liveIds, scene.uid));
}

// Re-keys every scene membership after renumberSynthIds(): `order` lists the
// old ids in their new display order, so old id order[i] becomes i + 1.
export function rekeyScenes(scenes, order) {
    if (!Array.isArray(order)) return scenes;
    const mapping = new Map();
    order.forEach((oldId, index) => {
        const id = toId(oldId);
        if (id !== null) mapping.set(id, index + 1);
    });
    const liveIds = order.map((_, index) => index + 1);
    return scenes.map(scene => {
        const mapped = (scene.synthIds || [])
            .map(id => mapping.get(id))
            .filter(id => id !== undefined);
        return createScene(mapped, liveIds, scene.uid);
    });
}

// What a scene's Play button must launch: its live selected synths start,
// every other live synth stops. An empty scene therefore starts nobody and
// stops every synth (following the same "unselected synths stop" rule).
export function sceneLaunchPlan(scene, liveIds) {
    const selected = new Set(scene?.synthIds || []);
    return {
        startIds: liveIds.filter(id => selected.has(id)),
        stopIds: liveIds.filter(id => !selected.has(id)),
    };
}

// Ids a scene still owns after later scenes were launched: its members
// minus the members of every engaged scene launched after it. An empty result
// means the scene is fully superseded (a shared synth continuing for a newer
// scene must not keep it active).
export function sceneExclusiveIds(scene, laterScenes) {
    const ids = new Set(scene?.synthIds || []);
    for (const later of laterScenes) {
        for (const id of later?.synthIds || []) ids.delete(id);
    }
    return [...ids];
}

// Phase of an engaged scene from the ids it still owns (its exclusive ids,
// see sceneExclusiveIds):
// - `playing`: at least one owned synth plays, none is armed;
// - `armed`: an owned synth waits for its launch boundary;
// - `idle`: none of its owned synths is active — the scene is really cut.
// `ownedIds` defaults to the full scene for callers that do not need the
// superseded-scene distinction.
export function sceneEngagedPhase(scene, entries, ownedIds = null) {
    const selected = new Set(ownedIds ?? scene?.synthIds ?? []);
    if (selected.size === 0) return 'idle';
    const stateOf = entry => entry.playbackState
        || (entry.playing ? 'playing' : 'stopped');

    const states = entries
        .filter(entry => selected.has(entry.id))
        .map(stateOf);
    if (states.includes('armed')) return 'armed';
    if (states.includes('playing')) return 'playing';
    return 'idle';
}

// Session payload: the vector order is the scene order, `synth_ids` matches
// the Rust SceneEntry field names.
export function scenesToSession(scenes) {
    return scenes.map(scene => ({ synth_ids: [...scene.synthIds] }));
}

// Restores scenes from a session payload. Missing/legacy fields are read as
// empty memberships; ids that do not exist in the restored stack are
// dropped so a hand-edited session never leaves a dangling reference.
export function scenesFromSession(raw, liveIds) {
    if (!Array.isArray(raw)) return [];
    return raw.map(entry => {
        const ids = Array.isArray(entry?.synth_ids)
            ? entry.synth_ids
            : (Array.isArray(entry?.synthIds) ? entry.synthIds : []);
        return createScene(ids, liveIds);
    });
}
