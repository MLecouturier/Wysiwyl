// Unit tests for the crash-recovery reporter (src/js/session/recovery.js):
// the payload shape sent to the backend and the coalescing of the reports.
// The timers and the transport are injected, so the test needs no DOM and no
// waiting.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    createRecoveryReporter, snapshotPayload, SNAPSHOT_INTERVAL_MS,
} from '../src/js/session/recovery.js';

// Fake timers: nothing fires until `run()`, which awaits the callbacks.
function fakeTimers() {
    const queued = new Map();
    let next = 1;
    return {
        setTimer(fn) {
            const id = next++;
            queued.set(id, fn);
            return id;
        },
        clearTimer(id) {
            queued.delete(id);
        },
        pending: () => queued.size,
        async run() {
            const callbacks = [...queued.values()];
            queued.clear();
            await Promise.all(callbacks.map(fn => fn()));
        },
    };
}

function reporterWith(sent, timers) {
    return createRecoveryReporter({
        buildUi: () => ({ bpm: 120, grid_slider: 1000 }),
        getPath: () => '/tmp/set.wysiwyl',
        getDocumentName: () => null,
        isDirty: () => true,
        isMirrorOpen: () => true,
        send: payload => { sent.push(payload); },
        setTimer: timers.setTimer,
        clearTimer: timers.clearTimer,
    });
}

test('the payload carries the UI state, the session file, the dirty flag and the mirror', () => {
    assert.deepEqual(
        snapshotPayload({
            buildUi: () => ({ bpm: 90 }),
            getPath: () => '/tmp/set.wysiwyl',
            getDocumentName: () => null,
            isDirty: () => true,
            isMirrorOpen: () => false,
        }),
        {
            ui: { bpm: 90 },
            path: '/tmp/set.wysiwyl',
            documentName: null,
            dirty: true,
            mirrorOpen: false,
        },
    );
});

test('a document that was never saved reports a null path and its title', () => {
    const payload = snapshotPayload({
        buildUi: () => ({}),
        getPath: () => undefined,
        getDocumentName: () => 'photo.jpg',
        isDirty: () => false,
        isMirrorOpen: () => false,
    });
    assert.equal(payload.path, null);
    assert.equal(payload.documentName, 'photo.jpg');
    assert.equal(payload.dirty, false);
    assert.equal(payload.mirrorOpen, false);
});

test('many edits in a row send a single report, with the latest state', async () => {
    const sent = [];
    const timers = fakeTimers();
    const reporter = reporterWith(sent, timers);

    reporter.schedule();
    reporter.schedule();
    reporter.schedule();
    assert.equal(timers.pending(), 1);
    assert.equal(sent.length, 0, 'nothing is sent before the window elapses');

    await timers.run();
    assert.equal(sent.length, 1);
    assert.equal(sent[0].ui.bpm, 120);
    assert.equal(sent[0].path, '/tmp/set.wysiwyl');
    assert.equal(timers.pending(), 0);
});

test('a new edit after a report arms a new window', async () => {
    const sent = [];
    const timers = fakeTimers();
    const reporter = reporterWith(sent, timers);

    reporter.schedule();
    await timers.run();
    reporter.schedule();
    assert.equal(timers.pending(), 1);
    await timers.run();
    assert.equal(sent.length, 2);
});

test('flush sends a pending change right away and cancels the timer', async () => {
    const sent = [];
    const timers = fakeTimers();
    const reporter = reporterWith(sent, timers);

    reporter.schedule();
    await reporter.flush();
    assert.equal(sent.length, 1);
    assert.equal(timers.pending(), 0, 'the timer must not fire a second report');
});

test('flush without a pending change sends nothing', async () => {
    const sent = [];
    const timers = fakeTimers();
    const reporter = reporterWith(sent, timers);

    await reporter.flush();
    assert.equal(sent.length, 0);
});

test('a failing report is swallowed: recovery never breaks the document', async () => {
    const errors = [];
    const originalError = console.error;
    console.error = (...args) => errors.push(args);
    try {
        const timers = fakeTimers();
        const reporter = createRecoveryReporter({
            buildUi: () => ({}),
            getPath: () => null,
            isDirty: () => false,
            isMirrorOpen: () => false,
            send: () => { throw new Error('ipc down'); },
            setTimer: timers.setTimer,
            clearTimer: timers.clearTimer,
        });
        reporter.schedule();
        await timers.run();
        assert.equal(errors.length, 1);
    } finally {
        console.error = originalError;
    }
});

test('the coalescing window is a few hundred milliseconds', () => {
    assert.ok(SNAPSHOT_INTERVAL_MS > 0 && SNAPSHOT_INTERVAL_MS <= 2000);
});
