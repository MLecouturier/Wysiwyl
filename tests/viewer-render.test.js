// Unit tests for the shared viewer rendering helpers
// (src/js/core/geometry.js).
// Only the pure helpers are exercised here: computeLayout and
// cellSetFromZones need no canvas, the drawing functions do and are out
// of scope for the node test runner.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    computeLayout, cellSetFromZones, MUTE_GLYPH,
    clampZoom, clampZoomCenter, computeZoomedLayout, zoomAtPoint,
} from '../src/js/core/geometry.js';

test('computeLayout contains a square grid in a square viewer', () => {
    assert.deepEqual(computeLayout(100, 100, 10, 10), {
        renderW: 100,
        renderH: 100,
        offsetX: 0,
        offsetY: 0,
        cellW: 10,
        cellH: 10,
        gridW: 10,
        gridH: 10,
    });
});

test('computeLayout letterboxes a wide grid in a square viewer', () => {
    const l = computeLayout(100, 100, 20, 10); // ratio 2 > viewer ratio 1
    assert.equal(l.renderW, 100);
    assert.equal(l.renderH, 50);
    assert.equal(l.offsetX, 0);
    assert.equal(l.offsetY, 25);
    assert.equal(l.cellW, 5);
    assert.equal(l.cellH, 5);
});

test('computeLayout pillarboxes a tall grid in a square viewer', () => {
    const l = computeLayout(100, 100, 10, 20); // ratio 0.5 < viewer ratio 1
    assert.equal(l.renderW, 50);
    assert.equal(l.renderH, 100);
    assert.equal(l.offsetX, 25);
    assert.equal(l.offsetY, 0);
});

test('computeLayout returns null when a dimension is missing', () => {
    assert.equal(computeLayout(0, 100, 10, 10), null);
    assert.equal(computeLayout(100, 0, 10, 10), null);
    assert.equal(computeLayout(100, 100, 0, 10), null);
    assert.equal(computeLayout(100, 100, 10, 0), null);
});

test('cellSetFromZones enumerates the covered cells as col,row keys', () => {
    const cells = cellSetFromZones([
        { order: 0, runs: [{ y: 0, x0: 0, x1: 1 }] },
        { order: 1, runs: [{ y: 2, x0: 3, x1: 3 }] },
    ]);
    assert.deepEqual([...cells].sort(), ['0,0', '1,0', '3,2']);
});

test('MUTE_GLYPH is the music rest character', () => {
    assert.equal(MUTE_GLYPH, '\u{1d19d}');
});

// ---------- Zoomed layout ----------

test('clampZoom keeps the zoom within its bounds', () => {
    assert.equal(clampZoom(0.2), 1);
    assert.equal(clampZoom(1000), 40);
    assert.equal(clampZoom(NaN), 1);
    assert.equal(clampZoom(2.5), 2.5);
});

test('clampZoomCenter centers an axis smaller than the viewer', () => {
    const c = clampZoomCenter(0.1, 0.9, 100, 100, 50, 200);
    assert.equal(c.x, 0.5); // 50 <= 100: centered
    // 200 > 100: margin = 100/(2*200) = 0.25, so 0.9 clamps to 0.75
    assert.equal(c.y, 0.75);
});

test('computeZoomedLayout falls back to the plain fit at zoom 1', () => {
    assert.deepEqual(
        computeZoomedLayout(100, 100, 10, 10, 1, 0.2, 0.8),
        computeLayout(100, 100, 10, 10),
    );
});

test('computeZoomedLayout magnifies around the center fraction', () => {
    const l = computeZoomedLayout(100, 100, 10, 10, 2, 0.5, 0.5);
    assert.equal(l.renderW, 200);
    assert.equal(l.renderH, 200);
    assert.equal(l.offsetX, -50); // 50 - 0.5 * 200
    assert.equal(l.offsetY, -50);
    assert.equal(l.cellW, 20);
    assert.equal(l.cellH, 20);
});

test('computeZoomedLayout clamps the center to keep the edges flush', () => {
    // Center asked at 0 (top-left): clamped to the margin 100/(2*200)
    const l = computeZoomedLayout(100, 100, 10, 10, 2, 0, 0);
    assert.equal(l.offsetX, 0);
    assert.equal(l.offsetY, 0);
});

test('zoomAtPoint keeps the image point under the cursor fixed', () => {
    const base = computeLayout(100, 100, 10, 10);
    const current = base; // zoom 1
    const next = zoomAtPoint(base, current, 25, 25, 2, 100, 100);
    assert.equal(next.zoom, 2);
    const l = computeZoomedLayout(100, 100, 10, 10, next.zoom, next.centerX, next.centerY);
    // The fraction 0.25 must land back under x = 25
    assert.ok(Math.abs(l.offsetX + 0.25 * l.renderW - 25) < 1e-9);
    assert.ok(Math.abs(l.offsetY + 0.25 * l.renderH - 25) < 1e-9);
});

test('zoomAtPoint resets to fit when the new zoom is at or below 1', () => {
    const base = computeLayout(100, 100, 10, 10);
    assert.deepEqual(zoomAtPoint(base, base, 30, 30, 0.5, 100, 100),
        { zoom: 1, centerX: 0.5, centerY: 0.5 });
});



// ---------- Interval-based outline ----------
// The zone and lasso outlines are traced from row intervals (merged runs)
// instead of one "col,row" per cell. The contour must stay exactly the union
// boundary: every cell edge whose neighbour is not covered.

import { strokeIntervals, zoneIntervals, fillIntervals } from '../src/js/core/geometry.js';
import { createMask, maskIntervals } from '../src/js/synth/cell-mask.js';

// Records the path segments of a fake 2D context in cell units (the tests
// draw one unit per cell), as undirected segments.
function recordContext() {
    const draw = [];
    let pen = null;
    return {
        ctx: {
            beginPath() { pen = null; },
            moveTo(x, y) { pen = [x, y]; },
            lineTo(x, y) {
                if (pen) draw.push([pen[0], pen[1], x, y]);
                pen = [x, y];
            },
            stroke() {},
            set lineWidth(_) {},
            set strokeStyle(_) {},
        },
        draw,
    };
}

// Splits every drawn segment into the unit cell edges it covers, so merged
// spans and per-cell edges compare equal.
function unitEdges(draw) {
    const edges = new Set();
    const key = (x0, y0, x1, y1) => {
        const a = `${x0},${y0}`;
        const b = `${x1},${y1}`;
        return a < b ? `${a}|${b}` : `${b}|${a}`;
    };
    for (const [x0, y0, x1, y1] of draw) {
        if (y0 === y1) {
            const step = x1 > x0 ? 1 : -1;
            for (let x = x0; x !== x1; x += step) edges.add(key(x, y0, x + step, y1));
        } else {
            const step = y1 > y0 ? 1 : -1;
            for (let y = y0; y !== y1; y += step) edges.add(key(x0, y, x1, y + step));
        }
    }
    return edges;
}

// Historical outline: one edge per covered cell side whose neighbour is not.
function oracleEdges(cells) {
    const edges = new Set();
    const key = (x0, y0, x1, y1) => {
        const a = `${x0},${y0}`;
        const b = `${x1},${y1}`;
        return a < b ? `${a}|${b}` : `${b}|${a}`;
    };
    for (const cell of cells) {
        const [col, row] = cell.split(',').map(Number);
        if (!cells.has(`${col},${row - 1}`)) edges.add(key(col, row, col + 1, row));
        if (!cells.has(`${col},${row + 1}`)) edges.add(key(col, row + 1, col + 1, row + 1));
        if (!cells.has(`${col - 1},${row}`)) edges.add(key(col, row, col, row + 1));
        if (!cells.has(`${col + 1},${row}`)) edges.add(key(col + 1, row, col + 1, row + 1));
    }
    return edges;
}

test('strokeIntervals traces the same contour as the per-cell outline', () => {
    let state = 7;
    const random = () => {
        state = (state * 1664525 + 1013904223) >>> 0;
        return state / 0x100000000;
    };
    const width = 14;
    const height = 9;
    for (let round = 0; round < 12; round++) {
        const mask = createMask(width, height);
        const cells = new Set();
        for (let row = 0; row < height; row++) {
            for (let col = 0; col < width; col++) {
                if (random() < 0.45) {
                    mask[row * width + col] = 1;
                    cells.add(`${col},${row}`);
                }
            }
        }
        const { ctx, draw } = recordContext();
        strokeIntervals(ctx, maskIntervals(mask, width, height), 0, 0, 1, 1);
        assert.deepEqual([...unitEdges(draw)].sort(), [...oracleEdges(cells)].sort(),
            `round ${round}`);
    }
});

test('zoneIntervals merges the runs of a zone union into one contour', () => {
    // Two touching zones (separate components in the model): the union has no
    // seam between them.
    const zones = [
        { order: 0, runs: [{ y: 0, x0: 0, x1: 0 }] },
        { order: 1, runs: [{ y: 0, x0: 1, x1: 1 }] },
    ];
    const rows = zoneIntervals(zones, 4, 2);
    assert.deepEqual(rows[0], [{ x0: 0, x1: 1 }]);
    const { ctx, draw } = recordContext();
    strokeIntervals(ctx, rows, 0, 0, 1, 1);
    // One rectangle around the two fused cells: six unit edges (top, bottom
    // and both ends) and no vertical edge between them.
    const edges = unitEdges(draw);
    assert.equal(edges.size, 6);
    assert.ok(![...edges].some(edge => edge === '1,0|1,1'));
});

test('fillIntervals paints one rectangle per merged run', () => {
    const painted = [];
    const ctx = { fillRect: (x, y, w, h) => painted.push([x, y, w, h]) };
    const mask = createMask(6, 2);
    for (let col = 1; col <= 3; col++) mask[0 * 6 + col] = 1; // row 0: 1..3
    mask[1 * 6 + 4] = 1;                                     // row 1: 4
    fillIntervals(ctx, maskIntervals(mask, 6, 2), 0, 0, 2, 3);
    assert.deepEqual(painted, [[2, 0, 6, 3], [8, 3, 2, 3]]);
});

// ---------- Zone painting ----------

import { drawZones, intersectZoneRuns } from '../src/js/core/geometry.js';

function paintContext() {
    const fills = [];
    const texts = [];
    return {
        fills,
        texts,
        save() {},
        restore() {},
        beginPath() {},
        moveTo() {},
        lineTo() {},
        stroke() {},
        fillText(text, x, y) { texts.push([text, x, y]); },
        fillRect(x, y, w, h) { fills.push([x, y, w, h]); },
        set globalAlpha(_) {},
        set globalCompositeOperation(_) {},
        set fillStyle(_) {},
        set strokeStyle(_) {},
        set lineWidth(_) {},
        set textAlign(_) {},
        set textBaseline(_) {},
        set font(_) {},
        setLineDash() {},
    };
}

const LAYOUT_8x6 = {
    offsetX: 0, offsetY: 0, cellW: 2, cellH: 2, renderW: 16, renderH: 12, gridW: 8, gridH: 6,
};

test('intersectZoneRuns clips silences to the selection', () => {
    const zones = [{ order: 0, runs: [{ y: 0, x0: 0, x1: 3 }] }];
    const mutes = [{ order: 0, runs: [{ y: 0, x0: 2, x1: 5 }] }];
    assert.deepEqual(intersectZoneRuns(mutes, zones, 8, 6), [{ y: 0, x0: 2, x1: 3 }]);
});

test('drawZones fills the selection, its outline and the muted cells', () => {
    const ctx = paintContext();
    drawZones(ctx, LAYOUT_8x6, {
        color: '#ff0000',
        zones: [{ order: 0, runs: [{ y: 0, x0: 0, x1: 2 }] }],
        // A silence outside the selection is ignored.
        muteZones: [{ order: 0, runs: [{ y: 0, x0: 1, x1: 6 }] }],
    });
    // Selection fill: one run; mutes: the clipped run (1..2).
    assert.deepEqual(ctx.fills, [
        [0, 0, 6, 2],   // zone fill (one merged run)
        [2, 0, 4, 2],   // mute veil, clipped to the selection
    ]);
    // Cell size 2px is below the glyph threshold: no rest glyph.
    assert.equal(ctx.texts.length, 0);
});

test('drawZones draws the rest glyph per muted cell when cells are large', () => {
    const ctx = paintContext();
    drawZones(ctx, { ...LAYOUT_8x6, cellW: 20, cellH: 20, renderW: 160, renderH: 120 }, {
        color: '#ff0000',
        zones: [{ order: 0, runs: [{ y: 0, x0: 0, x1: 2 }] }],
        muteZones: [{ order: 0, runs: [{ y: 0, x0: 0, x1: 2 }] }],
    });
    assert.equal(ctx.texts.length, 3);
    assert.ok(ctx.texts.every(([glyph]) => glyph === MUTE_GLYPH));
});
