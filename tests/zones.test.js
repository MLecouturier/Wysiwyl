// Unit tests for the frontend zone model (src/js/core/geometry.js), the twin of
// the Rust `zone` module. Pure logic, no DOM and no Tauri globals: run
// with `npm test` (node --test, no bundler needed).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    nextZoneOrder,
    seedZoneOrder,
    rectZone,
    zoneCellSet,
    zoneContains,
    zoneIntersectsRect,
    zonesPixelCount,
    zonesEqual,
    rebuildZones,
    mergeZones,
    zonesFromMask,
} from '../src/js/core/geometry.js';
import { createMask, createRank } from '../src/js/synth/cell-mask.js';

const sortedCells = (set) => [...set].sort();
const runsOf = (zone) => zone.runs.map((r) => [r.y, r.x0, r.x1]);
const cellSet = (cells) => new Set(cells.map(([x, y]) => `${x},${y}`));

test('rectZone builds one run per row', () => {
    const z = rectZone(2, 1, 3, 2, 0);
    assert.deepEqual(runsOf(z), [[1, 2, 4], [2, 2, 4]]);
    assert.equal(z.order, 0);
});

test('rectZone without an explicit order consumes the creation counter', () => {
    seedZoneOrder([]); // counter back to 1
    assert.equal(rectZone(0, 0, 1, 1).order, 1);
    assert.equal(rectZone(0, 0, 1, 1).order, 2);
});

test('zoneCellSet enumerates the covered cells as col,row keys', () => {
    const z = rectZone(2, 1, 3, 2, 0);
    assert.deepEqual(sortedCells(zoneCellSet([z])),
        ['2,1', '2,2', '3,1', '3,2', '4,1', '4,2']);
});

test('zoneContains checks the cell against the runs', () => {
    const z = rectZone(2, 1, 3, 2, 0); // rows 1-2, cols 2-4
    assert.equal(zoneContains(z, 2, 1), true);
    assert.equal(zoneContains(z, 4, 2), true);
    assert.equal(zoneContains(z, 5, 1), false); // right of the run
    assert.equal(zoneContains(z, 1, 1), false); // left of the run
    assert.equal(zoneContains(z, 2, 0), false); // above
    assert.equal(zoneContains(z, 2, 3), false); // below
});

test('zoneContains scans every run of a row (U-shape)', () => {
    // A U-shaped component: the middle row carries two disjoint runs,
    // joined through the row below
    const cells = [
        [0, 0], [1, 0],
        [0, 1], [1, 1], [4, 1], [5, 1],
        [0, 2], [1, 2], [2, 2], [3, 2], [4, 2], [5, 2],
    ];
    const u = rebuildZones([], cellSet(cells))[0];
    assert.equal(zoneContains(u, 0, 1), true);
    assert.equal(zoneContains(u, 1, 1), true);
    assert.equal(zoneContains(u, 4, 1), true);
    assert.equal(zoneContains(u, 5, 1), true);
    assert.equal(zoneContains(u, 2, 1), false); // the gap
    assert.equal(zoneContains(u, 2, 2), true); // the bridge below
});

test('zoneIntersectsRect detects overlap', () => {
    const z = rectZone(2, 1, 3, 2, 0); // rows 1-2, cols 2-4
    assert.equal(zoneIntersectsRect(z, { x: 0, y: 0, w: 3, h: 3 }), true);
    assert.equal(zoneIntersectsRect(z, { x: 0, y: 0, w: 2, h: 2 }), false);
    assert.equal(zoneIntersectsRect(z, { x: 5, y: 0, w: 2, h: 2 }), false);
    assert.equal(zoneIntersectsRect(z, { x: 4, y: 2, w: 1, h: 1 }), true);
});

test('zonesPixelCount sums the run lengths exactly', () => {
    assert.equal(zonesPixelCount([rectZone(2, 1, 3, 2, 0)]), 6);
    assert.equal(zonesPixelCount([
        rectZone(0, 0, 2, 2, 0),
        rectZone(5, 5, 3, 1, 1),
    ]), 4 + 3);
});

test('zonesEqual is order-sensitive on zones and runs', () => {
    const a = [rectZone(0, 0, 2, 1, 0)];
    assert.equal(zonesEqual(a, [rectZone(0, 0, 2, 1, 0)]), true);
    assert.equal(zonesEqual(a, [rectZone(0, 0, 2, 1, 1)]), false); // order differs
    assert.equal(zonesEqual(a, [rectZone(0, 0, 3, 1, 0)]), false); // runs differ
    assert.equal(zonesEqual(a, []), false);
});

test('rebuildZones fuses components keeping the eldest order', () => {
    seedZoneOrder([]);
    const a = rectZone(0, 0, 1, 1, 1); // order 1
    const b = rectZone(2, 0, 1, 1, 5); // order 5
    const out = rebuildZones([a, b], cellSet([[0, 0], [1, 0], [2, 0]]));
    assert.equal(out.length, 1);
    assert.equal(out[0].order, 1);
    assert.deepEqual(runsOf(out[0]), [[0, 0, 2]]);
});

test('rebuildZones splits a component keeping the parent order for every fragment', () => {
    seedZoneOrder([]);
    const parent = rectZone(0, 0, 3, 1, 3); // one row, cols 0-2, order 3
    const out = rebuildZones([parent], cellSet([[0, 0], [2, 0]])); // middle erased
    assert.equal(out.length, 2);
    assert.deepEqual(out.map((z) => z.order), [3, 3]);
    // Sorted canonically by top-left: (0,0) before (2,0)
    assert.deepEqual(runsOf(out[0]), [[0, 0, 0]]);
    assert.deepEqual(runsOf(out[1]), [[0, 2, 2]]);
});

test('rebuildZones gives fresh orders to genuinely new components', () => {
    seedZoneOrder([]); // next order is 1
    const out = rebuildZones([], cellSet([[4, 4]]));
    assert.equal(out.length, 1);
    assert.equal(out[0].order, 1);
});

test('rebuildZones returns an empty list for an empty cell set', () => {
    assert.deepEqual(rebuildZones([rectZone(0, 0, 1, 1, 0)], new Set()), []);
});

test('seedZoneOrder resumes past every order already in use', () => {
    seedZoneOrder([{ order: 2, runs: [] }, { order: 7, runs: [] }]);
    assert.equal(nextZoneOrder(), 8);
});

test('mergeZones fuses touching zones keeping the base order', () => {
    const base = [rectZone(0, 0, 2, 1, 10)];   // (0,0),(1,0)
    const added = [rectZone(0, 1, 2, 1, 99)];  // (0,1),(1,1), touches the base
    const merged = mergeZones(base, added);
    assert.equal(merged.length, 1);            // one connected component
    assert.equal(merged[0].order, 10);         // the base order survives
    assert.deepEqual(sortedCells(zoneCellSet(merged)), ['0,0', '0,1', '1,0', '1,1']);
});

test('mergeZones keeps the base order when zones overlap', () => {
    const base = [rectZone(0, 0, 2, 2, 5)];
    const added = [rectZone(1, 1, 2, 2, 7)];
    const merged = mergeZones(base, added);
    assert.equal(merged.length, 1);
    assert.equal(merged[0].order, 5);
    assert.deepEqual(sortedCells(zoneCellSet(merged)),
        ['0,0', '0,1', '1,0', '1,1', '1,2', '2,1', '2,2']);
});

test('mergeZones keeps disjoint zones distinct', () => {
    const base = [rectZone(0, 0, 1, 1, 1)];
    const added = [rectZone(5, 5, 1, 1, 2)];
    const merged = mergeZones(base, added);
    assert.equal(merged.length, 2);
    assert.deepEqual(merged.map(z => z.order).sort((a, b) => a - b), [1, 2]);
});

test('mergeZones with an empty side is a no-op', () => {
    const base = [rectZone(0, 0, 2, 1, 3)];
    assert.deepEqual(zoneCellSet(mergeZones(base, [])), zoneCellSet(base));
    assert.deepEqual(zoneCellSet(mergeZones([], base)), zoneCellSet(base));
});

// ---------- Run-based rebuild (zonesFromMask) ----------
// The selection tools rebuild their components from a grid mask instead of a
// set of "col,row" keys. `rebuildZones` stays the reference: both must agree
// on the components, their inherited orders and the order numbers consumed
// for new ones (the synth reads its zones zone by zone, in that order).

function maskAndRank(orderedCells, width, height) {
    const mask = createMask(width, height);
    const rank = createRank(width, height);
    orderedCells.forEach((key, index) => {
        const [col, row] = key.split(',').map(Number);
        mask[row * width + col] = 1;
        rank[row * width + col] = index;
    });
    return { mask, rank };
}

// Compares the two rebuilds from the same starting counter, so the fresh
// order numbers must match too.
function assertSameRebuild(oldZones, orderedCells, width, height) {
    const unique = [...new Set(orderedCells)];
    seedZoneOrder(oldZones);
    const expected = rebuildZones(oldZones, new Set(unique));
    const { mask, rank } = maskAndRank(unique, width, height);
    seedZoneOrder(oldZones);
    const actual = zonesFromMask(oldZones, mask, width, height, rank);
    assert.deepEqual(actual, expected);
}

const rowMajorCells = (cells) =>
    [...cells].sort((a, b) => {
        const [ax, ay] = a.split(',').map(Number);
        const [bx, by] = b.split(',').map(Number);
        return ay - by || ax - bx;
    });

test('zonesFromMask matches rebuildZones on a fresh selection', () => {
    assertSameRebuild([], rowMajorCells(['4,4', '0,0', '1,0']), 10, 10);
});

test('zonesFromMask fuses with an existing zone keeping its order', () => {
    const base = [rectZone(0, 0, 2, 2, 7)];
    assertSameRebuild(base, [...zoneCellSet(base), '2,0'], 10, 10);
});

test('zonesFromMask keeps the parent order on every fragment of a split', () => {
    const parent = [rectZone(0, 0, 3, 1, 4)];
    // Remove the middle cell: the remaining ends stay one component here,
    // so split a vertical bar instead.
    const bar = [rectZone(2, 0, 1, 3, 5)];
    assertSameRebuild(bar, ['2,0', '2,2'], 10, 10);
    assertSameRebuild(parent, ['0,0'], 10, 10);
});

test('zonesFromMask numbers several new components in discovery order', () => {
    // Three disjoint blobs: the creation order must follow the insertion
    // order, not the geometry.
    const ordered = ['6,1', '7,1', '1,4', '2,4', '4,0'];
    assertSameRebuild([], ordered, 10, 10);
});

test('zonesFromMask agrees with rebuildZones on random edits', () => {
    let state = 12345;
    const random = () => {
        state = (state * 1664525 + 1013904223) >>> 0;
        return state / 0x100000000;
    };
    const width = 12;
    const height = 9;
    for (let round = 0; round < 40; round++) {
        // A few random old zones.
        const oldZones = [];
        const zones = 1 + Math.floor(random() * 3);
        for (let i = 0; i < zones; i++) {
            // Inside the grid: the mask rebuild clips, the Set rebuild does
            // not, and a selection is always clipped by the time it is edited.
            const w = 1 + Math.floor(random() * 3);
            const h = 1 + Math.floor(random() * 3);
            const x = Math.floor(random() * (width - w));
            const y = Math.floor(random() * (height - h));
            oldZones.push(rectZone(x, y, w, h, zones - i)); // orders 3,2,1…
        }
        // Their cells first, then random additions (the historical insertion
        // order of a union gesture).
        const ordered = [...rowMajorCells(zoneCellSet(oldZones))];
        const additions = 1 + Math.floor(random() * 8);
        for (let i = 0; i < additions; i++) {
            ordered.push(`${Math.floor(random() * width)},${Math.floor(random() * height)}`);
        }
        assertSameRebuild(oldZones, ordered, width, height);
    }
});
