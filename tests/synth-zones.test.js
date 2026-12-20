// Unit tests for the synth zone helpers (src/js/synth/selection.js) and the
// mask primitives they run on (src/js/synth/cell-mask.js). Only the pure
// helpers are exercised; the send/edit functions are IPC- and DOM-bound.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { muteCellSet, selectionMode } from '../src/js/synth/selection.js';
import {
    affectedMasks, createMask, createRank, floodRegion, globalRegion, maskFromZones,
    maskRuns,
} from '../src/js/synth/cell-mask.js';
import { viewer } from '../src/js/core/state.js';

// Collects a mask as "col,row" keys, sorted (the tests compare sets).
function maskKeys(mask, width, height) {
    return maskRuns(mask, width, height)
        .flatMap(run => {
            const keys = [];
            for (let col = run.x0; col <= run.x1; col++) keys.push(`${col},${run.y}`);
            return keys;
        })
        .sort();
}

function maskFromKeys(keys, width, height) {
    const mask = createMask(width, height);
    for (const key of keys) {
        const [col, row] = key.split(',').map(Number);
        mask[row * width + col] = 1;
    }
    return mask;
}

test('muteCellSet enumerates the cells of the mute zones', () => {
    const hi = {
        muteZones: [{
            order: 0,
            runs: [{ y: 0, x0: 0, x1: 1 }, { y: 1, x0: 0, x1: 0 }],
        }],
    };
    assert.deepEqual([...muteCellSet(hi)].sort(), ['0,0', '0,1', '1,0']);
});

test('muteCellSet is empty without mute zones', () => {
    assert.equal(muteCellSet({ muteZones: [] }).size, 0);
});

test('selectionMode resolves the editing mode from the modifiers', () => {
    assert.equal(selectionMode(false, false), 'add');
    assert.equal(selectionMode(true, false), 'remove');
    assert.equal(selectionMode(false, true), 'silence');
    assert.equal(selectionMode(true, true), 'unsilence');
});

test('maskFromZones rasterizes runs and drops out-of-grid cells', () => {
    const mask = maskFromZones([
        { order: 0, runs: [{ y: 0, x0: 0, x1: 1 }, { y: 5, x0: 0, x1: 0 }] },
        { order: 1, runs: [{ y: 1, x0: 3, x1: 9 }] },
    ], 4, 2);
    assert.deepEqual(maskKeys(mask, 4, 2), ['0,0', '1,0', '3,1']);
});

// A 2x2 lasso: enclosed cells "0,0" and "1,0"; "0,1" is selected but not
// enclosed, "1,0" is enclosed and muted.
const ENCLOSED = ['0,0', '1,0'];
const SELECTED = ['0,1', '1,0'];
const MUTED = ['1,0'];

function affected(mode, selected, muted) {
    const width = 2, height = 2;
    const region = maskFromKeys(ENCLOSED, width, height);
    const selectedMask = maskFromKeys(selected, width, height);
    const mutedMask = maskFromKeys(muted, width, height);
    const out = affectedMasks(
        mode, region, selectedMask, mutedMask,
        createMask(width, height), createMask(width, height), width, height);
    return {
        affected: maskKeys(out.affected, width, height),
        willMute: maskKeys(out.willMute, width, height),
        changed: out.changed,
    };
}

test('affectedMasks (add) returns every enclosed cell', () => {
    const r = affected('add', SELECTED, MUTED);
    assert.deepEqual(r.affected, ['0,0', '1,0']);
    assert.deepEqual(r.willMute, []);
    assert.equal(r.changed, 2);
});

test('affectedMasks (remove) keeps only the enclosed selected cells', () => {
    const r = affected('remove', SELECTED, MUTED);
    assert.deepEqual(r.affected, ['1,0']);
    assert.deepEqual(r.willMute, []);
});

test('affectedMasks (silence) toggles enclosed selected cells, veiling the played ones', () => {
    const r = affected('silence', SELECTED, MUTED);
    assert.deepEqual(r.affected, ['1,0']);
    // "1,0" is already muted: it will play again, so it is not veiled
    assert.deepEqual(r.willMute, []);
});

test('affectedMasks (silence) veils a played enclosed selected cell', () => {
    const r = affected('silence', SELECTED, []);
    assert.deepEqual(r.affected, ['1,0']);
    assert.deepEqual(r.willMute, ['1,0']);
});

test('affectedMasks (unsilence) keeps only the enclosed muted cells', () => {
    const r = affected('unsilence', SELECTED, MUTED);
    assert.deepEqual(r.affected, ['1,0']);
    assert.deepEqual(r.willMute, []);
});

test('affectedMasks reports no change when the gesture changes nothing', () => {
    const r = affected('remove', ['0,1'], MUTED);
    assert.deepEqual(r.affected, []);
    assert.equal(r.changed, 0);
});

// A 4x1 image: black, black, white, black (RGBA per pixel).
function setWandFixture() {
    viewer.processedPixels = {
        width: 4,
        height: 1,
        rgba: new Uint8ClampedArray([
            0, 0, 0, 255,
            0, 0, 0, 255,
            255, 255, 255, 255,
            0, 0, 0, 255,
        ]),
    };
    viewer.gridW = 4;
    viewer.gridH = 1;
}

test('floodRegion selects only the pixels connected to the seed', () => {
    setWandFixture();
    const mask = createMask(4, 1);
    const rank = createRank(4, 1);
    const count = floodRegion({ col: 0, row: 0 }, 0, viewer.processedPixels.rgba, 4, 1, mask, rank);
    // The white pixel blocks the flood: the trailing black pixel is not reached.
    assert.deepEqual(maskKeys(mask, 4, 1), ['0,0', '1,0']);
    assert.equal(count, 2);
    // Insertion (DFS) order drives the zone creation order.
    assert.equal(rank[0], 0);
    assert.equal(rank[1], 1);
    assert.equal(rank[3], -1);
});

test('globalRegion selects every in-tolerance pixel, touching or not', () => {
    setWandFixture();
    const mask = createMask(4, 1);
    const rank = createRank(4, 1);
    globalRegion({ col: 0, row: 0 }, 0, viewer.processedPixels.rgba, 4, 1, mask, rank);
    // The trailing black pixel matches by color even though it is disconnected.
    assert.deepEqual(maskKeys(mask, 4, 1), ['0,0', '1,0', '3,0']);
    // Row-major insertion order.
    assert.deepEqual([rank[0], rank[1], rank[3]], [0, 1, 2]);
});
