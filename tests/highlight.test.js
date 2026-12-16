// Unit tests for the synth highlight state (src/js/synth/highlight-model.js):
// the three-state cycle, the one-synth-at-a-time rule, the reset when a card
// stops being the active one, the id renumbering — and the fact that the
// state is purely ephemeral (nothing of it can end up in a saved payload).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    HIGHLIGHT_MODES, isHighlightMode, nextHighlightMode, isHighlightAvailable,
    highlightIcon, highlightTitleKey, createHighlightStore,
} from '../src/js/synth/highlight-model.js';

test('the cycle is Off -> Note -> Rhythm -> Off', () => {
    assert.deepEqual(HIGHLIGHT_MODES, ['off', 'note', 'rhythm']);
    assert.equal(nextHighlightMode('off'), 'note');
    assert.equal(nextHighlightMode('note'), 'rhythm');
    assert.equal(nextHighlightMode('rhythm'), 'off');
    // An unknown state restarts from the beginning of the cycle
    assert.equal(nextHighlightMode('whatever'), 'note');
    assert.equal(isHighlightMode('note'), true);
    assert.equal(isHighlightMode('off'), true);
    assert.equal(isHighlightMode(undefined), false);
});

test('the rhythm picture is skipped when it would say nothing', () => {
    // One note length at most, or the play pattern on: Off -> Note -> Off,
    // and no state leads to the rhythm picture.
    const context = { rhythm: false };
    assert.equal(nextHighlightMode('off', context), 'note');
    assert.equal(nextHighlightMode('note', context), 'off');
    // A stale rhythm state (the card changed under it) restarts on Note
    assert.equal(nextHighlightMode('rhythm', context), 'note');
    for (const mode of HIGHLIGHT_MODES) {
        assert.notEqual(nextHighlightMode(mode, context), 'rhythm');
    }
    // The full cycle is unchanged when the rhythm picture makes sense
    assert.equal(nextHighlightMode('note', { rhythm: true }), 'rhythm');
});

test('a mode is available only when its context allows it', () => {
    for (const mode of ['off', 'note']) {
        assert.equal(isHighlightAvailable(mode), true);
        assert.equal(isHighlightAvailable(mode, { rhythm: false }), true);
    }
    assert.equal(isHighlightAvailable('rhythm'), true);
    assert.equal(isHighlightAvailable('rhythm', { rhythm: true }), true);
    assert.equal(isHighlightAvailable('rhythm', { rhythm: false }), false);
    assert.equal(isHighlightAvailable('nope', { rhythm: true }), false);
});

test('each state has its own glyph and tooltip key', () => {
    assert.deepEqual(
        HIGHLIGHT_MODES.map(highlightIcon),
        ['palette', 'music_note', 'graphic_eq'],
    );
    assert.deepEqual(
        HIGHLIGHT_MODES.map(highlightTitleKey),
        ['synth.highlightOff', 'synth.highlightNote', 'synth.highlightRhythm'],
    );
    // An unknown mode falls back to the off look
    assert.equal(highlightIcon('nope'), 'palette');
    assert.equal(highlightTitleKey('nope'), 'synth.highlightOff');
});

test('a fresh store is off everywhere', () => {
    const store = createHighlightStore();
    assert.equal(store.get(1), 'off');
    assert.equal(store.active(), null);
    assert.equal(store.size(), 0);
});

test('cycling one synth walks the three states', () => {
    const store = createHighlightStore();
    assert.equal(store.cycle(3), 'note');
    assert.deepEqual(store.active(), { id: 3, mode: 'note' });
    assert.equal(store.cycle(3), 'rhythm');
    assert.deepEqual(store.active(), { id: 3, mode: 'rhythm' });
    assert.equal(store.cycle(3), 'off');
    assert.equal(store.active(), null);
});

test('only one synth is highlighted at a time', () => {
    const store = createHighlightStore();
    store.set(1, 'note');
    store.set(2, 'rhythm');
    assert.equal(store.get(1), 'off');
    assert.equal(store.get(2), 'rhythm');
    assert.equal(store.size(), 1);
    assert.deepEqual(store.active(), { id: 2, mode: 'rhythm' });
});

test('a synth that stops being active loses its highlight', () => {
    const store = createHighlightStore();
    store.set(1, 'note');
    store.forget(1);
    assert.equal(store.get(1), 'off');
    assert.equal(store.active(), null);
});

test('rekeying follows the id renumbering', () => {
    const store = createHighlightStore();
    store.set(2, 'rhythm');
    // The synth that was 2nd from the top is the first one now
    store.rekey([2, 1, 3]);
    assert.equal(store.get(1), 'rhythm');
    assert.equal(store.get(2), 'off');
    assert.deepEqual(store.active(), { id: 1, mode: 'rhythm' });
    // A missing order entry simply drops the state
    store.rekey([]);
    assert.equal(store.active(), null);
});

test('setting an unknown mode falls back to off', () => {
    const store = createHighlightStore();
    store.set(1, 'note');
    assert.equal(store.set(1, 'garbage'), 'off');
    assert.equal(store.get(1), 'off');
});

test('clearing drops every highlight', () => {
    const store = createHighlightStore();
    store.set(1, 'note');
    store.clear();
    assert.equal(store.active(), null);
    assert.equal(store.size(), 0);
});

test('the highlight state cannot leak into a serialized payload', () => {
    // Ephemeral by construction: the store holds a Map (JSON-serializes to
    // {}), exposes no field a save could pick up, and the session format has
    // no highlight entry.
    const store = createHighlightStore();
    store.set(1, 'rhythm');
    assert.equal(JSON.stringify(store), '{}');
    assert.deepEqual(Object.keys(store).sort(), [
        'active', 'clear', 'cycle', 'entries', 'forget', 'get', 'rekey', 'set', 'size',
    ]);
});
