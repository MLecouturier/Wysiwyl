// Crash recovery: keeps the backend's in-memory snapshot of the
// frontend-owned session state up to date.
//
// The engine (image, synths, transport) lives in Rust and keeps running when
// the webview dies: Tauri reloads the page, which comes back with no image
// and no synth card. The page therefore reports the half of the session it
// owns (image sliders, colors, LFOs, scenes, projection effect, current
// session file) and, on the next load, asks the backend for the whole live
// session (see src-tauri/src/recovery.rs and the restore path in main.js).
//
// Reporting is throttled: a slider drag or a zone edit only needs to be
// reflected a few hundred milliseconds later, and the backend merely stores
// the payload. `flush()` pushes a pending change immediately (window hidden
// or unloaded, document replaced).

// Coalescing window of the reports, in milliseconds.
export const SNAPSHOT_INTERVAL_MS = 500;

// The payload of `report_session_ui`, built from the live UI: what a crash
// recovery needs that the backend cannot know by itself. Pure, so the shape
// is testable without a DOM.
export function snapshotPayload({ buildUi, getPath, getDocumentName, isDirty, isMirrorOpen }) {
    return {
        ui: buildUi(),
        path: getPath() ?? null,
        // Title of a document that has no session file yet (the image's
        // name): the restored window keeps showing it.
        documentName: getDocumentName() ?? null,
        dirty: !!isDirty(),
        mirrorOpen: !!isMirrorOpen(),
    };
}

const defaultSend = ({ ui, path, documentName, dirty, mirrorOpen }) =>
    window.__TAURI__.core.invoke('report_session_ui', {
        ui, path, documentName, dirty, mirrorOpen,
    });

// Reporter: `schedule()` on every tracked edit, `flush()` before the page
// goes away. The timers and the transport are injectable for the tests; the
// defaults are the platform ones.
export function createRecoveryReporter({
    buildUi, getPath, getDocumentName, isDirty, isMirrorOpen,
    intervalMs = SNAPSHOT_INTERVAL_MS,
    send = defaultSend,
    setTimer = setTimeout,
    clearTimer = clearTimeout,
}) {
    let timer = null;
    let pending = false;

    async function deliver() {
        if (!pending) return;
        pending = false;
        try {
            await send(snapshotPayload({
                buildUi, getPath, getDocumentName, isDirty, isMirrorOpen,
            }));
        } catch (err) {
            // Recovery is best effort: a failed report must never disturb
            // the document the user is working on.
            console.error('Error in report_session_ui:', err);
        }
    }

    async function fire() {
        timer = null;
        await deliver();
    }

    // Records a change: one report per window, the last state winning.
    function schedule() {
        pending = true;
        if (timer !== null) return;
        timer = setTimer(fire, intervalMs);
    }

    // Pushes a pending change right away (page hidden / unloading, or a
    // document replacement that must not leave the previous one behind).
    async function flush() {
        if (timer !== null) {
            clearTimer(timer);
            timer = null;
        }
        await deliver();
    }

    return { schedule, flush };
}
