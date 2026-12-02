// Unit tests for the session saveability predicates
// (src/js/session/session.js). They decide whether the save button is
// active and whether closing / opening asks to save first.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { sessionHasContent, canSaveSession } from '../src/js/session/session.js';

test('sessionHasContent requires an image and at least one synth', () => {
    assert.equal(sessionHasContent({ hasImage: true, synthCount: 1 }), true);
    assert.equal(sessionHasContent({ hasImage: true, synthCount: 3 }), true);
    assert.equal(sessionHasContent({ hasImage: false, synthCount: 1 }), false);
    assert.equal(sessionHasContent({ hasImage: true, synthCount: 0 }), false);
    assert.equal(sessionHasContent({ hasImage: false, synthCount: 0 }), false);
});

test('sessionHasContent coerces the flag and the count', () => {
    assert.equal(sessionHasContent({ hasImage: 1, synthCount: 2 }), true);
    assert.equal(sessionHasContent({ hasImage: true, synthCount: '2' }), true);
    assert.equal(sessionHasContent({ hasImage: null, synthCount: 2 }), false);
    assert.equal(sessionHasContent({ hasImage: true, synthCount: 0 }), false);
});

test('canSaveSession also requires unsaved changes', () => {
    assert.equal(canSaveSession({ hasImage: true, synthCount: 1, dirty: true }), true);
    assert.equal(canSaveSession({ hasImage: true, synthCount: 1, dirty: false }), false);
    assert.equal(canSaveSession({ hasImage: true, synthCount: 0, dirty: true }), false);
    assert.equal(canSaveSession({ hasImage: false, synthCount: 1, dirty: true }), false);
    assert.equal(canSaveSession({ hasImage: false, synthCount: 0, dirty: false }), false);
});
