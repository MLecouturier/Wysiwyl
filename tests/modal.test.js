// Unit tests for the modal manager (src/js/core/modal.js): the stacking of
// overlays, the exclusive `modal` shortcut scope, the focus restore and the
// Escape cancellation. Only the DOM touch points are stubbed (a fake overlay
// and a counting `document`): the manager itself runs as shipped.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { openModal, closeModal, whenModalsClosed } from '../src/js/core/modal.js';
import { shortcuts, SCOPE } from '../src/js/core/shortcuts.js';

// The manager installs its Tab trap on `document` and probes
// `document.activeElement`; both are absent from the node runtime.
const documentStub = { added: 0, removed: 0, activeElement: null };
documentStub.addEventListener = () => { documentStub.added += 1; };
documentStub.removeEventListener = () => { documentStub.removed += 1; };
globalThis.document = documentStub;

// Minimal stand-in for a modal overlay: only what the manager touches.
function makeOverlay() {
    const classes = new Set(['hidden']);
    return {
        classList: {
            add: name => classes.add(name),
            remove: name => classes.delete(name),
            contains: name => classes.has(name),
        },
        querySelectorAll: () => [],
        contains: () => false,
        get hidden() { return classes.has('hidden'); },
    };
}

function escapeEvent() {
    return {
        key: 'Escape', code: 'Escape',
        ctrlKey: false, metaKey: false, altKey: false, shiftKey: false,
        repeat: false, preventDefault() {},
    };
}

test('opening a modal shows it and activates the exclusive modal scope', () => {
    const overlay = makeOverlay();
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), false);

    openModal(overlay);
    assert.equal(overlay.hidden, false);
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), true);

    closeModal(overlay);
    assert.equal(overlay.hidden, true);
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), false);
});

test('the scope and the Tab trap only release with the last modal', () => {
    const first = makeOverlay();
    const second = makeOverlay();
    // Two distinct modals stack; the trap is installed once and released once.
    openModal(first);
    openModal(second);
    assert.equal(documentStub.added - documentStub.removed, 1);

    closeModal(second);
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), true);
    assert.equal(documentStub.added - documentStub.removed, 1);

    closeModal(first);
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), false);
    assert.equal(documentStub.added - documentStub.removed, 0);
});

test('re-opening an open overlay, or closing a closed one, is a no-op', () => {
    const overlay = makeOverlay();
    const other = makeOverlay();
    openModal(overlay);
    openModal(overlay); // already open: must not stack a second entry
    closeModal(other);  // never opened: must not touch the stack

    // One Escape still cancels the single entry
    assert.equal(shortcuts.handleEvent(escapeEvent()), true);
    assert.equal(overlay.hidden, true);
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), false);
});

test('closing a modal restores the focus it had before opening', () => {
    const overlay = makeOverlay();
    let restored = 0;
    const previous = { focus: () => { restored += 1; } };
    documentStub.activeElement = previous;

    openModal(overlay);
    documentStub.activeElement = null; // focus moved inside the modal
    closeModal(overlay);

    assert.equal(restored, 1);
});

test('Escape runs the topmost modal own onRequestClose, not a blind close', () => {
    const overlay = makeOverlay();
    let asked = 0;
    openModal(overlay, { onRequestClose: () => { asked += 1; } });

    assert.equal(shortcuts.handleEvent(escapeEvent()), true);
    assert.equal(asked, 1);
    // The handler owns the closing: the manager did not hide the overlay
    assert.equal(overlay.hidden, false);

    closeModal(overlay);
});

test('Escape without a modal does not consume the key', () => {
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), false);
    assert.equal(shortcuts.handleEvent(escapeEvent()), false);
});

test('whenModalsClosed runs immediately when nothing is open', () => {
    let ran = 0;
    whenModalsClosed(() => { ran += 1; });
    assert.equal(ran, 1);
});

test('whenModalsClosed waits for the last modal and runs once', () => {
    const first = makeOverlay();
    const second = makeOverlay();
    let ran = 0;

    openModal(first);
    openModal(second);
    whenModalsClosed(() => { ran += 1; });

    // Still stacked: nothing runs
    closeModal(second);
    assert.equal(ran, 0);

    closeModal(first);
    assert.equal(ran, 1);

    // One-shot: a later modal does not replay it
    const third = makeOverlay();
    openModal(third);
    closeModal(third);
    assert.equal(ran, 1);
});

test('whenModalsClosed callbacks may open a modal themselves', () => {
    const first = makeOverlay();
    const dialog = makeOverlay();
    openModal(first);
    // The quickstart guide is deferred like this: the callback opens its own
    // modal as soon as the stack empties.
    whenModalsClosed(() => openModal(dialog));

    closeModal(first);
    assert.equal(dialog.hidden, false);
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), true);

    closeModal(dialog);
    assert.equal(shortcuts.isScopeActive(SCOPE.MODAL), false);
});
