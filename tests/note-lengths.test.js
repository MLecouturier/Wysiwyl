// Unit tests for the note-length selection model
// (src/js/synth/note-lengths.js): the normal set, the play pattern's single
// step length, and how a click writes one without ever touching the other.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    NOTE_LENGTHS, isNoteLength, normalizeLengths, shortestLength,
    resolvePatternLength, effectiveLengths, clickLength, patternDisablesControls,
} from '../src/js/synth/note-lengths.js';

test('the five lengths are listed shortest first', () => {
    assert.deepEqual(NOTE_LENGTHS,
        ['sixteenth', 'eighth', 'quarter', 'half', 'whole']);
    assert.ok(NOTE_LENGTHS.every(isNoteLength));
    assert.equal(isNoteLength('breve'), false);
    assert.equal(isNoteLength(undefined), false);
});

test('normalizeLengths deduplicates, drops unknown keys and never empties', () => {
    assert.deepEqual(normalizeLengths(['whole', 'eighth', 'whole']), ['eighth', 'whole']);
    assert.deepEqual(normalizeLengths(['breve', 'half']), ['half']);
    // Canonical order is the button order, whatever the input order
    assert.deepEqual(normalizeLengths(['whole', 'sixteenth']), ['sixteenth', 'whole']);
    // Empty / missing / unusable input: the UI always keeps one length
    assert.deepEqual(normalizeLengths([]), ['quarter']);
    assert.deepEqual(normalizeLengths(undefined), ['quarter']);
    assert.deepEqual(normalizeLengths(['nope']), ['quarter']);
});

test('shortestLength picks the shortest enabled length', () => {
    assert.equal(shortestLength(['half', 'whole']), 'half');
    assert.equal(shortestLength(['whole']), 'whole');
    assert.equal(shortestLength([]), 'quarter'); // fallback length
});

test('first activation resolves the pattern length to the shortest normal one', () => {
    // A session, a scene or a template saved before the field existed: no
    // pattern length at all, whichever way it comes back from JSON.
    assert.equal(resolvePatternLength(['sixteenth', 'quarter'], undefined), 'sixteenth');
    assert.equal(resolvePatternLength(['sixteenth', 'quarter'], null), 'sixteenth');
    assert.equal(resolvePatternLength(['whole', 'eighth'], null), 'eighth');
    // Empty normal set: the default length
    assert.equal(resolvePatternLength([], null), 'quarter');
});

test('later activations keep the stored pattern length', () => {
    // Once picked, the pattern length no longer follows the normal set
    assert.equal(resolvePatternLength(['half', 'whole'], 'sixteenth'), 'sixteenth');
    assert.equal(resolvePatternLength(['quarter'], 'whole'), 'whole');
    // An unknown value falls back like a missing one
    assert.equal(resolvePatternLength(['half'], 'breve'), 'half');
});

test('the effective lengths follow the mode', () => {
    // Normal mode: the whole set
    assert.deepEqual(effectiveLengths(['eighth', 'whole'], 'half', false), ['eighth', 'whole']);
    // Pattern mode: the single step length, resolved when it was never picked
    assert.deepEqual(effectiveLengths(['eighth', 'whole'], 'half', true), ['half']);
    assert.deepEqual(effectiveLengths(['eighth', 'whole'], null, true), ['eighth']);
});

test('a normal-mode click toggles a length and never unchecks the last one', () => {
    const state = { normalLengths: ['quarter'], patternLength: 'eighth', patternEnabled: false };
    // Adding keeps the pattern length as it was
    assert.deepEqual(clickLength(state, 'whole'), {
        normalLengths: ['quarter', 'whole'], patternLength: 'eighth',
    });
    // Unchecking an active length is allowed while another remains
    const two = { normalLengths: ['quarter', 'whole'], patternLength: null, patternEnabled: false };
    assert.deepEqual(clickLength(two, 'quarter'), {
        normalLengths: ['whole'], patternLength: null,
    });
    // The last remaining one stays checked
    assert.deepEqual(clickLength(state, 'quarter'), {
        normalLengths: ['quarter'], patternLength: 'eighth',
    });
    // An unknown key is a no-op
    assert.deepEqual(clickLength(two, 'breve'), {
        normalLengths: ['quarter', 'whole'], patternLength: null,
    });
});

test('a pattern-mode click selects exactly one length and keeps the active one', () => {
    const state = { normalLengths: ['eighth', 'whole'], patternLength: 'quarter', patternEnabled: true };
    // Exclusive selection: the normal set is left untouched
    assert.deepEqual(clickLength(state, 'half'), {
        normalLengths: ['eighth', 'whole'], patternLength: 'half',
    });
    // Clicking the already active length keeps it (never a deselect)
    assert.deepEqual(clickLength(state, 'quarter'), {
        normalLengths: ['eighth', 'whole'], patternLength: 'quarter',
    });
    // A first click pins a length even when none was ever picked
    const fresh = { normalLengths: ['eighth', 'whole'], patternLength: null, patternEnabled: true };
    assert.deepEqual(clickLength(fresh, 'eighth'), {
        normalLengths: ['eighth', 'whole'], patternLength: 'eighth',
    });
});

test('the two states never overwrite each other', () => {
    const normal = ['eighth', 'quarter'];
    // Pattern clicks leave the normal set byte-for-byte identical
    let state = { normalLengths: normal, patternLength: 'whole', patternEnabled: true };
    for (const key of ['sixteenth', 'whole', 'half', 'half']) {
        state = { ...state, ...clickLength(state, key) };
        assert.deepEqual(state.normalLengths, normal);
    }
    assert.equal(state.patternLength, 'half');
    // Normal clicks leave the pattern length byte-for-byte identical
    state = { normalLengths: normal, patternLength: 'half', patternEnabled: false };
    for (const key of ['whole', 'eighth', 'sixteenth']) {
        state = { ...state, ...clickLength(state, key) };
        assert.equal(state.patternLength, 'half');
    }
    assert.deepEqual(state.normalLengths, ['sixteenth', 'quarter', 'whole']);
});

test('the play pattern disables the legato tie and the length inversion', () => {
    assert.deepEqual(patternDisablesControls(true), { legato: true, reverse: true });
    assert.deepEqual(patternDisablesControls(false), { legato: false, reverse: false });
    assert.deepEqual(patternDisablesControls(undefined), { legato: false, reverse: false });
});
