// Unit tests for the scene model (src/js/synth/scenes-model.js) and the
// scene labels shared by every locale.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
    addScene, createScene, dedupeEmptyScenes, isEmptyScene, moveScene,
    normalizeSceneSynthIds, pruneScenes, rekeyScenes, removeScene,
    sceneEngagedPhase, sceneExclusiveIds, sceneLaunchPlan,
    sceneSynthIdsFromPlayback, scenesFromSession, scenesToSession,
    toggleSceneSynth,
} from '../src/js/synth/scenes-model.js';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');

test('a new scene selects the synths that are currently playing or armed', () => {
    const entries = [
        { id: 1, playing: true },
        { id: 2, playing: false },
        { id: 3, playing: true },
        { id: 4, playing: false },
    ];
    assert.deepEqual(sceneSynthIdsFromPlayback(entries), [1, 3]);
    assert.deepEqual(sceneSynthIdsFromPlayback([]), []);
});

test('scene memberships are unique, valid and follow the synth stack order', () => {
    const live = [3, 1, 2];
    assert.deepEqual(normalizeSceneSynthIds([1, 9, 1, 3, '2'], live), [3, 1, 2]);
    assert.deepEqual(normalizeSceneSynthIds([1, 9, 1], null), [1, 9]);
});

test('toggling a synth adds then removes it from the scene', () => {
    const live = [1, 2, 3];
    let scene = createScene([1], live);
    scene = toggleSceneSynth(scene, 3, live);
    assert.deepEqual(scene.synthIds, [1, 3]);
    scene = toggleSceneSynth(scene, 1, live);
    assert.deepEqual(scene.synthIds, [3]);
    assert.equal(isEmptyScene(scene), false);
    assert.equal(isEmptyScene(toggleSceneSynth(scene, 3, live)), true);
});

test('a second empty scene is never created', () => {
    const live = [1, 2];
    const empty = createScene([], live);
    const scenes = [empty];

    assert.strictEqual(addScene(scenes, [], live), scenes);
    assert.equal(addScene(scenes, [2], live).length, 2);
    assert.deepEqual(addScene([], [], live), [empty]);
});

test('only one empty scene is kept, preferring the row being edited', () => {
    const scenes = [
        createScene([], [1, 2]), // index 0
        createScene([1], [1, 2]), // index 1
        createScene([], [1, 2]), // index 2
    ];
    assert.deepEqual(dedupeEmptyScenes(scenes, 2), [scenes[1], scenes[2]]);
    assert.deepEqual(dedupeEmptyScenes(scenes), [scenes[0], scenes[1]]);
});

test('scenes can be reordered and deleted', () => {
    const a = createScene([1], [1, 2]);
    const b = createScene([2], [1, 2]);
    const c = createScene([1, 2], [1, 2]);
    assert.deepEqual(moveScene([a, b, c], 0, 2), [b, c, a]);
    assert.deepEqual(moveScene([a, b, c], 2, 0), [c, a, b]);
    assert.deepEqual(moveScene([a, b, c], 1, 1), [a, b, c]);
    assert.deepEqual(removeScene([a, b, c], 1), [a, c]);
});

test('pruning drops removed synth ids and keeps the scene order', () => {
    const scenes = [
        createScene([1, 2], [1, 2, 3]),
        createScene([3], [1, 2, 3]),
    ];
    assert.deepEqual(pruneScenes(scenes, [1, 3]), [
        createScene([1], [1, 3]),
        createScene([3], [1, 3]),
    ]);
});

test('rekeying follows the synth id renumbering', () => {
    // Old ids 1, 2, 3 become new ids 2, 3, 1 respectively.
    const scenes = [
        createScene([1, 2], [1, 2, 3]),
        createScene([3], [1, 2, 3]),
    ];
    assert.deepEqual(rekeyScenes(scenes, [3, 1, 2]), [
        createScene([2, 3], [1, 2, 3]),
        createScene([1], [1, 2, 3]),
    ]);
});

test('reordering synth tabs also updates the scene toggle order', () => {
    // The scene contains the old synths 1 and 3. Dragging old 3 above old 1
    // gives the order [3, 1, 2]: their new ids are 1 and 2, so the toggles
    // must read [1, 2] in that new stack order.
    const scene = createScene([1, 3], [1, 2, 3]);
    const rekeyed = rekeyScenes([scene], [3, 1, 2]);
    assert.deepEqual(rekeyed[0].synthIds, [1, 2]);
    assert.equal(rekeyed[0].uid, scene.uid);

    // The same order change reaches the scenes through synth-list-changed,
    // which re-normalizes memberships against the current live order even
    // when no id renumbering is needed.
    const normalized = pruneScenes([scene], [3, 1, 2]);
    assert.deepEqual(normalized[0].synthIds, [3, 1]);
});

test('scenes round-trip through the session payload', () => {
    const scenes = [
        createScene([2, 1], [1, 2]),
        createScene([], [1, 2]),
    ];
    const raw = scenesToSession(scenes);
    assert.deepEqual(raw, [{ synth_ids: [1, 2] }, { synth_ids: [] }]);
    assert.deepEqual(scenesFromSession(raw, [1, 2]), scenes);
    assert.deepEqual(scenesFromSession(undefined, [1, 2]), []);
    // Stale and duplicate ids are dropped on restore.
    assert.deepEqual(scenesFromSession([{ synth_ids: [1, 99, 1] }], [1, 2]), [
        createScene([1], [1, 2]),
    ]);
});

test('a scene launch starts its selection and stops the other live synths', () => {
    const live = [1, 2, 3, 4];
    assert.deepEqual(sceneLaunchPlan(createScene([1, 3], live), live), {
        startIds: [1, 3],
        stopIds: [2, 4],
    });
    assert.deepEqual(sceneLaunchPlan(createScene([], live), live), {
        startIds: [],
        stopIds: [1, 2, 3, 4],
    });
});

test('an engaged scene keeps its identity through list edits', () => {
    const scene = createScene([1], [1, 2]);
    const uid = scene.uid;
    assert.equal(Number.isInteger(uid), true);
    assert.equal(toggleSceneSynth(scene, 2, [1, 2]).uid, uid);
    assert.equal(pruneScenes([scene], [1, 2])[0].uid, uid);
    assert.equal(rekeyScenes([scene], [2, 1])[0].uid, uid);
    const list = [scene];
    assert.strictEqual(moveScene(list, 0, 0), list);
});

test('an engaged scene stays active until all its synths stop', () => {
    const scene = createScene([1, 2], [1, 2, 3]);
    const entry = (id, playbackState) => ({ id, playbackState });

    assert.equal(sceneEngagedPhase(scene, [
        entry(1, 'playing'), entry(2, 'playing'), entry(3, 'stopped'),
    ]), 'playing');
    // External synths do not cut the scene.
    assert.equal(sceneEngagedPhase(scene, [
        entry(1, 'playing'), entry(2, 'playing'), entry(3, 'playing'),
    ]), 'playing');
    // One member stopping does not cut the scene either.
    assert.equal(sceneEngagedPhase(scene, [
        entry(1, 'playing'), entry(2, 'stopped'), entry(3, 'stopped'),
    ]), 'playing');
    // An armed member makes the whole engaged scene read as armed.
    assert.equal(sceneEngagedPhase(scene, [
        entry(1, 'playing'), entry(2, 'armed'), entry(3, 'stopped'),
    ]), 'armed');
    assert.equal(sceneEngagedPhase(scene, [
        entry(1, 'armed'), entry(2, 'armed'), entry(3, 'stopped'),
    ]), 'armed');
    // All its synths stopped: the scene is really cut.
    assert.equal(sceneEngagedPhase(scene, [
        entry(1, 'stopped'), entry(2, 'stopped'), entry(3, 'stopped'),
    ]), 'idle');
    assert.equal(sceneEngagedPhase(createScene([], [1, 2]), [
        entry(1, 'playing'), entry(2, 'stopped'),
    ]), 'idle');
});

test('a newer scene supersedes the shared synths of the previous one', () => {
    const sceneA = createScene([1, 2], [1, 2, 3]);
    const sceneB = createScene([1, 3], [1, 2, 3]);
    // The shared synth 1 belongs to B now: A only owns 2.
    assert.deepEqual(sceneExclusiveIds(sceneA, [sceneB]), [2]);
    // A is not active anymore once its exclusive synth 2 stops, even though
    // the shared synth 1 keeps playing for B.
    assert.equal(sceneEngagedPhase(sceneA, [
        { id: 1, playbackState: 'playing' },
        { id: 2, playbackState: 'stopped' },
        { id: 3, playbackState: 'playing' },
    ], sceneExclusiveIds(sceneA, [sceneB])), 'idle');
    assert.equal(sceneEngagedPhase(sceneA, [
        { id: 1, playbackState: 'playing' },
        { id: 2, playbackState: 'playing' },
        { id: 3, playbackState: 'playing' },
    ], sceneExclusiveIds(sceneA, [sceneB])), 'playing');

    // If every synth of A is shared with later scenes, A is fully superseded.
    const overlapping = createScene([1], [1, 2, 3]);
    assert.deepEqual(sceneExclusiveIds(overlapping, [sceneB]), []);
    const chained = createScene([1, 2], [1, 2, 3]);
    const sceneC = createScene([2], [1, 2, 3]);
    assert.deepEqual(sceneExclusiveIds(chained, [sceneB, sceneC]), []);
});

test('every supported locale has the same scene labels', () => {
    const read = locale => JSON.parse(readFileSync(join(root, `src/i18n/${locale}.json`), 'utf8')).scenes;
    const en = read('en');
    const fr = read('fr');
    assert.ok(en && fr);
    assert.deepEqual(Object.keys(fr).sort(), Object.keys(en).sort());
    for (const key of [
        'title', 'add', 'collapse', 'expand', 'noSynths', 'label', 'play',
        'stop', 'cancel', 'remove', 'dragHandle', 'includeSynth',
        'excludeSynth',
    ]) {
        assert.equal(typeof en[key], 'string');
        assert.equal(typeof fr[key], 'string');
    }
});
