// Unit tests for the playback lead (src/js/synth/cursor-lead.js): the lead
// bound and the id-renumbering of the announcement sequences.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { boundedLead, rekeyedMap } from '../src/js/synth/cursor-lead.js';

test('boundedLead keeps the configured lead below 90% of the step', () => {
    // A 40 ms lead on a 500 ms step is well inside the bound
    assert.equal(boundedLead(40, 500), 40);
});

test('boundedLead caps the lead at 90% of the step', () => {
    // A 40 ms lead on a 20 ms step would reach into the next pixel: capped
    assert.equal(boundedLead(40, 20), 18);
});

test('boundedLead falls back to zero without a usable step', () => {
    assert.equal(boundedLead(40, 0), 0);
    assert.equal(boundedLead(40, -5), 0);
    assert.equal(boundedLead(40, NaN), 0);
});

test('rekeyedMap follows a synth id renumbering', () => {
    // The order lists the old ids top to bottom: old 3 becomes 1, old 1
    // becomes 2, and their sequences travel with them.
    const old = new Map([[1, 10], [3, 30]]);
    assert.deepEqual([...rekeyedMap(old, [3, 1])], [[1, 30], [2, 10]]);
});

test('rekeyedMap drops removed ids and a reused id starts from scratch', () => {
    const old = new Map([[1, 10], [2, 20], [3, 30]]);
    // Synth 3 removed: its sequence is dropped, so a later synth reusing id 3
    // (whose backend counter restarts at 0) is not swallowed.
    const next = rekeyedMap(old, [1, 2]);
    assert.deepEqual([...next], [[1, 10], [2, 20]]);
    assert.equal(next.has(3), false);
    // An empty order is a full reset (session or document load); a non-array
    // order is defensive and also yields an empty map.
    assert.equal(rekeyedMap(old, []).size, 0);
    assert.equal(rekeyedMap(old, null).size, 0);
});
