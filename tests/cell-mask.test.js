// Unit tests for the typed-array cell masks (src/js/synth/cell-mask.js).
//
// The lasso fill is the performance-critical rewrite of the historical
// per-cell point-in-polygon test, so it is checked here against that
// implementation kept verbatim as an oracle: same cells, same insertion
// order (which drives the zone creation order, i.e. the synth's reading
// order). The only intended difference is the clip to the grid.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    createMask, createRank, lassoRegion, maskRuns, rasterizeZones, rectRegion,
} from '../src/js/synth/cell-mask.js';

// ---------- Historical implementation (oracle) ----------

function pointInPolygon(px, py, poly) {
    let inside = false;
    for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
        const xi = poly[i].x, yi = poly[i].y;
        const xj = poly[j].x, yj = poly[j].y;
        if ((yi > py) !== (yj > py) &&
            px < ((xj - xi) * (py - yi)) / (yj - yi) + xi) {
            inside = !inside;
        }
    }
    return inside;
}

// Historical Bresenham walk; cells outside the grid are dropped (the new
// implementation's one intended behavioural fix).
function addSegmentCells(x0, y0, x1, y1, out, width, height) {
    x0 = Math.floor(x0); y0 = Math.floor(y0);
    x1 = Math.floor(x1); y1 = Math.floor(y1);
    const dx = Math.abs(x1 - x0);
    const dy = Math.abs(y1 - y0);
    const sx = x0 < x1 ? 1 : -1;
    const sy = y0 < y1 ? 1 : -1;
    let err = dx - dy;
    for (;;) {
        if (x0 >= 0 && y0 >= 0 && x0 < width && y0 < height) out.add(`${x0},${y0}`);
        if (x0 === x1 && y0 === y1) break;
        const e2 = 2 * err;
        if (e2 > -dy) { err -= dy; x0 += sx; }
        if (e2 < dx) { err += dx; y0 += sy; }
    }
}

// Enclosed cells as a Set, in the historical insertion order (interior row
// by row, then the boundary along the polyline).
function oracleLasso(points, start, width, height) {
    const poly = points.slice();
    poly.push({ x: start.col + 0.5, y: start.row + 0.5 });
    if (points.length === 1) poly.push({ x: points[0].x, y: points[0].y + 0.01 });

    const xs = poly.map(p => p.x);
    const ys = poly.map(p => p.y);
    const minCol = Math.max(0, Math.floor(Math.min(...xs)));
    const maxCol = Math.min(width - 1, Math.ceil(Math.max(...xs)));
    const minRow = Math.max(0, Math.floor(Math.min(...ys)));
    const maxRow = Math.min(height - 1, Math.ceil(Math.max(...ys)));

    const enclosed = new Set();
    for (let row = minRow; row <= maxRow; row++) {
        for (let col = minCol; col <= maxCol; col++) {
            if (pointInPolygon(col + 0.5, row + 0.5, poly)) enclosed.add(`${col},${row}`);
        }
    }
    for (let i = 1; i < poly.length; i++) {
        addSegmentCells(poly[i - 1].x, poly[i - 1].y, poly[i].x, poly[i].y, enclosed, width, height);
    }
    return enclosed;
}

// The mask's cells in insertion (rank) order.
function rankedKeys(mask, rank, width) {
    const cells = [];
    for (let i = 0; i < mask.length; i++) {
        if (!mask[i]) continue;
        cells.push({ rank: rank[i], key: `${i % width},${Math.floor(i / width)}` });
    }
    cells.sort((a, b) => a.rank - b.rank);
    return cells.map(cell => cell.key);
}

function lassoKeys(points, start, width, height) {
    const mask = createMask(width, height);
    const rank = createRank(width, height);
    lassoRegion({ points, start, width, height, mask, rank });
    return rankedKeys(mask, rank, width);
}

// Deterministic pseudorandom generator, so a failure reproduces.
function rng(seed) {
    let state = seed >>> 0;
    return () => {
        state = (state * 1664525 + 1013904223) >>> 0;
        return state / 0x100000000;
    };
}

// ---------- Tests ----------

test('a rectangular lasso selects exactly the interior and its boundary', () => {
    const keys = lassoKeys(
        [{ x: 1, y: 1 }, { x: 4, y: 1 }, { x: 4, y: 3 }, { x: 1, y: 3 }],
        { col: 1, row: 1 }, 6, 5);
    // Interior first (cell centres inside the shape), row by row, then the
    // traced boundary — the historical insertion order.
    assert.deepEqual(keys, [
        '1,1', '2,1', '3,1',
        '1,2', '2,2', '3,2',
        '4,1', '4,2', '4,3', '3,3', '2,3', '1,3',
    ]);
});

test('a simple click selects only the clicked cell (degenerate polygon)', () => {
    const keys = lassoKeys([{ x: 2.4, y: 1.6 }], { col: 2, row: 1 }, 6, 5);
    assert.deepEqual(keys, ['2,1']);
});

test('a lasso whose closure crosses the image only selects the crossed cells', () => {
    // The gesture started on cell (0,0): the closing segment always runs back
    // to its centre, even when every traced point lies outside the image.
    const points = [{ x: -8, y: -8 }, { x: -4, y: -8 }, { x: -4, y: -4 }, { x: -8, y: -4 }];
    const start = { col: 0, row: 0 };
    const keys = lassoKeys(points, start, 6, 5);
    assert.deepEqual(keys, [...oracleLasso(points, start, 6, 5)]);
    // Nothing enclosed on the outside: only cells the closure line crosses.
    assert.ok(keys.every(key => key === '0,0' || key.startsWith('0,')));
});

test('a lasso crossing the image edge is clipped to the grid', () => {
    const points = [{ x: -2, y: -2 }, { x: 1.2, y: -2 }, { x: 1.2, y: 1.2 }, { x: -2, y: 1.2 }];
    const start = { col: 0, row: 0 };
    const keys = lassoKeys(points, start, 6, 5);
    assert.deepEqual(keys, [...oracleLasso(points, start, 6, 5)]);
    // Exactly the four cells around the top-left corner of the grid.
    assert.deepEqual([...keys].sort(), ['0,0', '0,1', '1,0', '1,1']);
});

test('the lasso fill matches the historical per-cell implementation, order included', () => {
    const width = 24;
    const height = 18;
    for (let seed = 1; seed <= 30; seed++) {
        const random = rng(seed);
        // A random walk around the grid, letting it leave the image.
        const points = [];
        let x = random() * width;
        let y = random() * height;
        const steps = 3 + Math.floor(random() * 40);
        for (let i = 0; i < steps; i++) {
            x += (random() - 0.5) * 8;
            y += (random() - 0.5) * 8;
            points.push({ x, y });
        }
        const start = {
            col: Math.max(0, Math.min(width - 1, Math.floor(x))),
            row: Math.max(0, Math.min(height - 1, Math.floor(y))),
        };
        const expected = [...oracleLasso(points, start, width, height)];
        assert.deepEqual(lassoKeys(points, start, width, height), expected, `seed ${seed}`);
    }
});

test('rectRegion fills row by row and clips to the grid', () => {
    const mask = createMask(4, 3);
    const rank = createRank(4, 3);
    const count = rectRegion({ x: 1, y: 1, w: 5, h: 5 }, 4, 3, mask, rank);
    assert.equal(count, 3 * 2);
    const keys = [];
    for (let i = 0; i < mask.length; i++) {
        if (mask[i]) keys.push(`${i % 4},${Math.floor(i / 4)}`);
    }
    assert.deepEqual(keys, ['1,1', '2,1', '3,1', '1,2', '2,2', '3,2']);
    assert.deepEqual([rank[1 * 4 + 1], rank[1 * 4 + 2], rank[2 * 4 + 3]], [0, 1, 5]);
});

test('rasterizeZones reports the clipped cell count', () => {
    const mask = createMask(4, 2);
    const count = rasterizeZones([
        { order: 0, runs: [{ y: 0, x0: 0, x1: 2 }, { y: 4, x0: 0, x1: 0 }] },
    ], 4, 2, mask);
    assert.equal(count, 3);
    assert.deepEqual(maskRuns(mask, 4, 2).map(run => [run.y, run.x0, run.x1]), [[0, 0, 2]]);
});
