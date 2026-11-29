// Unit tests for the vertical drag mapping of numeric inputs
// (src/js/core/drag-value.js). The DOM installer (attachVerticalDrag) is not
// exercised here; the pure mapping function is.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { computeDragValue, DRAG_TRAVEL } from '../src/js/core/drag-value.js';

test('no displacement keeps the starting value', () => {
    assert.equal(computeDragValue(60, 0, 0, 127, 1), 60);
});

test('up increases and down decreases, over DRAG_TRAVEL for the full range', () => {
    // Half the travel up spans half of the 0..127 range (63.5 -> rounded 64).
    assert.equal(computeDragValue(0, DRAG_TRAVEL / 2, 0, 127, 1), 64);
    assert.equal(computeDragValue(127, -DRAG_TRAVEL / 2, 0, 127, 1), 64);
});

test('the result is clamped to the range', () => {
    assert.equal(computeDragValue(100, 10_000, 0, 127, 1), 127);
    assert.equal(computeDragValue(5, -10_000, 0, 127, 1), 0);
    assert.equal(computeDragValue(1, -10_000, 1, 128, 1), 1);
});

test('the step is anchored on the starting value (like the wheel)', () => {
    // Chance probability: step 5. Dragging down 10 px from 100 drops one
    // step (95), not to an arbitrary grid point.
    assert.equal(computeDragValue(100, -10, 1, 100, 5), 95);
    // A tiny displacement does not cross a step.
    assert.equal(computeDragValue(100, -3, 1, 100, 5), 100);
    // The starting phase is preserved for an off-grid value.
    assert.equal(computeDragValue(37, 0, 1, 100, 5), 37);
});

test('a custom travel scales the sensitivity', () => {
    assert.equal(computeDragValue(0, 100, 0, 100, 1, 100), 100);
    assert.equal(computeDragValue(0, 50, 0, 100, 1, 100), 50);
});
