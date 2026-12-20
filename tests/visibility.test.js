// Unit tests for the viewer visibility rule (src/js/core/visibility.js): the
// page, platform window and dock state combine into one boolean, and the
// watcher reports each flip once.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { createVisibilityWatcher, isHiddenFrom } from '../src/js/core/visibility.js';

test('a page visible with a shown, restored window is not hidden', () => {
    assert.equal(isHiddenFrom({ documentHidden: false, visible: true, minimized: false }), false);
});

test('a hidden page counts as hidden', () => {
    assert.equal(isHiddenFrom({ documentHidden: true, visible: true, minimized: false }), true);
});

test('a window the platform reports as not visible counts as hidden', () => {
    // The case document.hidden misses on macOS: the app hidden with Cmd+H.
    assert.equal(isHiddenFrom({ documentHidden: false, visible: false, minimized: false }), true);
});

test('a minimized window counts as hidden', () => {
    assert.equal(isHiddenFrom({ documentHidden: false, visible: true, minimized: true }), true);
});

test('a missing platform state falls back to the page state alone', () => {
    assert.equal(isHiddenFrom({ documentHidden: false }), false);
    assert.equal(isHiddenFrom({ documentHidden: true }), true);
});

test('the watcher reports each visibility flip exactly once', async () => {
    const seen = [];
    let platform = { visible: true, minimized: false };
    const watcher = createVisibilityWatcher({
        onChange: hidden => seen.push(hidden),
        readPlatform: async () => platform,
    });

    assert.equal(await watcher.probe(), false);
    assert.deepEqual(seen, []); // no flip: it starts visible

    platform = { visible: false, minimized: false };
    assert.equal(await watcher.probe(), true);
    assert.equal(await watcher.probe(), true); // still hidden: no new event
    assert.deepEqual(seen, [true]);

    platform = { visible: true, minimized: false };
    assert.equal(await watcher.probe(), false);
    assert.deepEqual(seen, [true, false]);
    assert.equal(watcher.isHidden(), false);
});

test('a failing platform probe keeps the page-only answer', async () => {
    const seen = [];
    const watcher = createVisibilityWatcher({
        onChange: hidden => seen.push(hidden),
        readPlatform: async () => { throw new Error('no window API'); },
    });
    assert.equal(await watcher.probe(), false);
    assert.deepEqual(seen, []);
});

// The backend clock only runs when the modulation is part of the sound (see
// src-tauri/src/heartbeat.rs): at least one LFO enabled, the transport active,
// and the window hidden *or* unfocused (the synchronous signal available at
// the moment Cmd+H takes the window away).
import { needsBackendClock } from '../src/js/core/visibility.js';

const BASE = { anyEnabled: true, hidden: false, focused: true, transportActive: true };

test('the backend clock runs while the transport plays and the window is away', () => {
    assert.equal(needsBackendClock({ ...BASE, hidden: true }), true);
    assert.equal(needsBackendClock({ ...BASE, hidden: false, focused: false }), true);
});

test('the backend clock stays off when the window is visible and focused', () => {
    assert.equal(needsBackendClock(BASE), false);
});

test('the backend clock needs an LFO and an active transport', () => {
    assert.equal(needsBackendClock({ ...BASE, anyEnabled: false, hidden: true }), false);
    assert.equal(needsBackendClock({ ...BASE, transportActive: false, hidden: true }), false);
});
