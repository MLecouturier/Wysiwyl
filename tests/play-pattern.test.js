// Unit tests for the synth play-pattern model (src/js/synth/play-pattern.js):
// section counts and lengths per numerator, the default pattern, section
// copying/removal, and the "at least one checked step" invariant.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    MAX_PATTERN_LENGTH, patternNumerator, maxSections, patternLengths,
    defaultPattern, normalizePattern, withEnabled,
    canAddSection, addSection, canRemoveSection, removeSection, toggleStep,
} from '../src/js/synth/play-pattern.js';
import { effectiveLengths } from '../src/js/synth/note-lengths.js';

test('maxSections is floor(16 / N)', () => {
    assert.equal(maxSections(4), 4);
    assert.equal(maxSections(5), 3);
    assert.equal(maxSections(9), 1);
    assert.equal(maxSections(16), 1);
    assert.equal(maxSections(1), 16);
    assert.equal(maxSections(0), 16); // clamped to 1
    assert.equal(maxSections(20), 1); // clamped to 16
});

test('patternLengths lists the whole sections that fit in 16 steps', () => {
    assert.deepEqual(patternLengths(4), [4, 8, 12, 16]);
    assert.deepEqual(patternLengths(5), [5, 10, 15]);
    assert.deepEqual(patternLengths(9), [9]);
    assert.deepEqual(patternLengths(16), [16]);
});

test('patternNumerator clamps to 1–16 and defaults to 4', () => {
    assert.equal(patternNumerator('7'), 7);
    assert.equal(patternNumerator(0), 1);
    assert.equal(patternNumerator(99), MAX_PATTERN_LENGTH);
    assert.equal(patternNumerator('nope'), 4);
});

test('the default pattern is one section with only the first step checked', () => {
    const pattern = defaultPattern(4);
    assert.equal(pattern.enabled, false);
    assert.equal(pattern.sections, 1);
    assert.deepEqual(pattern.steps, [true, false, false, false]);
    assert.deepEqual(defaultPattern(9).steps,
        [true, false, false, false, false, false, false, false, false]);
});

test('withEnabled keeps the pattern and sets the option', () => {
    const enabled = withEnabled(defaultPattern(4), true, 4);
    assert.equal(enabled.enabled, true);
    assert.deepEqual(enabled.steps, [true, false, false, false]);
    assert.equal(enabled.sections, 1);
});

test('normalizePattern restores the invariant of a restored state', () => {
    // Odd length: truncated to a whole number of sections
    assert.deepEqual(normalizePattern({ steps: [true, false, false, false, false, false] }, 4).steps,
        [true, false, false, false]);
    // Too long: capped to 16
    assert.equal(normalizePattern({ steps: Array(20).fill(true) }, 4).steps.length, 16);
    // All unchecked: the first step is checked
    const repaired = normalizePattern({ steps: Array(4).fill(false) }, 4);
    assert.deepEqual(repaired.steps, [true, false, false, false]);
    // No steps at all: one default section
    assert.deepEqual(normalizePattern({}, 5).steps, [true, false, false, false, false]);
});

test('adding a section copies the previous one', () => {
    const pattern = { enabled: true, steps: [true, false, false, false], sections: 1 };
    const added = addSection(pattern, 4);
    assert.deepEqual(added.steps, [true, false, false, false, true, false, false, false]);
    assert.equal(added.sections, 2);
    assert.equal(added.enabled, true);
});

test('adding is refused when the 16-step limit is reached', () => {
    const fourSections = { enabled: true, steps: Array(16).fill(false).map((_, i) => i === 0), sections: 4 };
    assert.equal(canAddSection(fourSections, 4), false);
    assert.equal(addSection(fourSections, 4), null);

    // N = 9: a second section would take 18 steps
    const nine = { enabled: true, steps: Array(9).fill(false).map((_, i) => i === 0), sections: 1 };
    assert.equal(canAddSection(nine, 9), false);
});

test('removing targets the last section only', () => {
    const twoSections = {
        enabled: true,
        steps: [true, false, false, false, false, true, false, false],
        sections: 2,
    };
    const removed = removeSection(twoSections, 4);
    assert.deepEqual(removed.steps, [true, false, false, false]);
    assert.equal(removed.sections, 1);

    // The first section is never removed
    assert.equal(canRemoveSection(removed, 4), false);
    assert.equal(removeSection(removed, 4), null);
});

test('removing the section that held the only checked step checks the first', () => {
    const twoSections = {
        enabled: true,
        steps: [false, false, false, false, true, false, false, false],
        sections: 2,
    };
    const removed = removeSection(twoSections, 4);
    assert.deepEqual(removed.steps, [true, false, false, false]);
});

test('unchecking the last checked step is refused', () => {
    const pattern = { enabled: true, steps: [true, false, false, false], sections: 1 };
    const refused = toggleStep(pattern, 4, 0);
    assert.equal(refused.refused, true);
    assert.deepEqual(refused.pattern.steps, [true, false, false, false]);

    // With at least two checked steps, unchecking is allowed
    const twoChecked = { enabled: true, steps: [true, false, true, false], sections: 1 };
    const toggled = toggleStep(twoChecked, 4, 2);
    assert.equal(toggled.refused, false);
    assert.deepEqual(toggled.pattern.steps, [true, false, false, false]);
});

test('checking an unchecked step adds it without losing the others', () => {
    const pattern = { enabled: true, steps: [true, false, false, false], sections: 1 };
    const toggled = toggleStep(pattern, 4, 2);
    assert.equal(toggled.refused, false);
    assert.deepEqual(toggled.pattern.steps, [true, false, true, false]);
});

// The play pattern and the note lengths are two independent states: turning
// the pattern on only changes which set the reading follows (see
// synth/note-lengths.js), never the normal selection.
test('toggling the play pattern leaves the note-length selection untouched', () => {
    const lengths = { normalLengths: ['eighth', 'whole'], patternLength: 'quarter' };
    const on = withEnabled(defaultPattern(4), true, 4);
    const off = withEnabled(on, false, 4);

    // Pattern on: the single step length drives the reading, the normal set
    // is kept aside as it was.
    assert.deepEqual(effectiveLengths(lengths.normalLengths, lengths.patternLength, on.enabled), ['quarter']);
    // Back to normal: exactly the set that was there before.
    assert.deepEqual(effectiveLengths(lengths.normalLengths, lengths.patternLength, off.enabled), ['eighth', 'whole']);
    // A session/scene without a pattern length falls back on the shortest
    assert.deepEqual(effectiveLengths(['eighth', 'whole'], null, true), ['eighth']);
});
