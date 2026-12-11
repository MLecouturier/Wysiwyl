// Unit tests for the image control slider mappings and the manual column
// entry (src/js/core/utils.js).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    SLIDER_STEPS, MIN_CELLS,
    sliderToCells, cellsToSlider,
    sliderToPosterizeLevels, posterizeLevelsToSlider,
    sliderToDitherLevels, complementInRange, parseGridWidthInput,
} from '../src/js/core/utils.js';

test('sliderToCells clamps to the grid bounds', () => {
    assert.equal(sliderToCells(0, 100), MIN_CELLS);
    assert.equal(sliderToCells(SLIDER_STEPS, 100), 100);
    // A missing or too-small max falls back to the minimum
    assert.equal(sliderToCells(500, 0), MIN_CELLS);
    assert.equal(sliderToCells(500, 1), MIN_CELLS);
    assert.equal(sliderToCells(500, undefined), MIN_CELLS);
});

test('sliderToCells is monotonically increasing', () => {
    let prev = -1;
    for (let v = 0; v <= SLIDER_STEPS; v += 50) {
        const cells = sliderToCells(v, 500);
        assert.ok(cells >= prev, `not monotonic at v=${v}`);
        prev = cells;
    }
});

test('cellsToSlider is the inverse of sliderToCells on reachable values', () => {
    const maxCells = 800;
    for (const cells of [2, 3, 10, 50, 200, 800]) {
        const v = cellsToSlider(cells, maxCells);
        assert.equal(sliderToCells(v, maxCells), cells, `round-trip for ${cells} cells`);
    }
});

test('posterize slider maps 0 to off and the range to levels', () => {
    assert.equal(sliderToPosterizeLevels(0), null);
    assert.equal(sliderToPosterizeLevels(1), 64); // first notch = most levels
    assert.equal(sliderToPosterizeLevels(SLIDER_STEPS), 2); // far right = fewest levels
});

test('posterizeLevelsToSlider is the inverse of sliderToPosterizeLevels', () => {
    for (const levels of [2, 4, 8, 16, 32, 64]) {
        const v = posterizeLevelsToSlider(levels);
        assert.equal(sliderToPosterizeLevels(v), levels, `round-trip for ${levels} levels`);
    }
});

test('posterizeLevelsToSlider maps off and legacy values', () => {
    assert.equal(posterizeLevelsToSlider(null), 0);
    assert.equal(posterizeLevelsToSlider(0), 0);
    assert.equal(posterizeLevelsToSlider(1), 0);
    // A level above the current maximum clamps to the strongest position
    assert.equal(posterizeLevelsToSlider(255), 1);
});

test('sliderToDitherLevels folds the off notch onto the level scale', () => {
    // Dithering always needs at least 2 levels: the "off" position and the
    // first notch both mean the weakest (most levels) setting.
    assert.equal(sliderToDitherLevels(0), 64);
    assert.equal(sliderToDitherLevels(1), 64);
    assert.equal(sliderToDitherLevels(SLIDER_STEPS), 2);
    // Away from the off notch it follows the posterize scale exactly
    for (const v of [1, 100, 500, 900, SLIDER_STEPS]) {
        assert.equal(sliderToDitherLevels(v), sliderToPosterizeLevels(v));
    }
    // Never null, and monotonic non-increasing
    let prev = 65;
    for (let v = 0; v <= SLIDER_STEPS; v += 25) {
        const levels = sliderToDitherLevels(v);
        assert.ok(levels <= prev, `not monotonic at v=${v}`);
        prev = levels;
    }
});

test('complementInRange mirrors a slider value and is an involution', () => {
    assert.equal(complementInRange(80, 0, 100), 20);
    assert.equal(complementInRange(0, 0, 100), 100);
    assert.equal(complementInRange(100, 0, 100), 0);
    for (const v of [0, 1, 20, 50, 80, 100]) {
        assert.equal(complementInRange(complementInRange(v, 0, 100), 0, 100), v);
    }
});

test('parseGridWidthInput accepts a whole column count within the grid bounds', () => {
    assert.equal(parseGridWidthInput('42', 800), 42);
    // Rounded like the slider itself (a typed 42.4 lands on 42)
    assert.equal(parseGridWidthInput('42.4', 800), 42);
    assert.equal(parseGridWidthInput('42.6', 800), 43);
    // The bounds are inclusive
    assert.equal(parseGridWidthInput(String(MIN_CELLS), 800), MIN_CELLS);
    assert.equal(parseGridWidthInput('800', 800), 800);
});

test('parseGridWidthInput refuses an unusable entry', () => {
    assert.equal(parseGridWidthInput('', 800), null);
    assert.equal(parseGridWidthInput('   ', 800), null);
    assert.equal(parseGridWidthInput('abc', 800), null);
    assert.equal(parseGridWidthInput('1', 800), null);      // below MIN_CELLS
    assert.equal(parseGridWidthInput('801', 800), null);    // above the image width
    assert.equal(parseGridWidthInput('-10', 800), null);
    // A missing/absurd image width cannot widen the accepted range
    assert.equal(parseGridWidthInput('10', undefined), null);
    assert.equal(parseGridWidthInput('10', 1), null);
});

test('the dither toggle mirrors Posterize into Levels on the slider scale', () => {
    // The documented example: 8 levels ↔ 58 levels
    const p8 = posterizeLevelsToSlider(8);
    const mirrored = complementInRange(p8, 0, SLIDER_STEPS);
    assert.equal(sliderToDitherLevels(mirrored), 58);
    // "Off" mirrors to the strongest dither level (2 levels)
    assert.equal(sliderToDitherLevels(complementInRange(0, 0, SLIDER_STEPS)), 2);
    // The slider-position mapping is an involution
    assert.equal(complementInRange(mirrored, 0, SLIDER_STEPS), p8);
});
