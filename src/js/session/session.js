// Session lifecycle: the current file, dirty tracking, the window
// title, the unsaved-changes modal and the close confirmation.

import { t } from '../core/i18n.js';
import { openModal, closeModal } from '../core/modal.js';

// Session lifecycle state: the current file path/name, the dirty flag and
// the window title, the unsaved-changes modal, the delegated dirty
// tracking, and the close-confirmation flow. The save/load operations
// themselves stay in main.js (they rebuild the whole UI); this module
// owns the state they read and write, plus the events that flip it.
//
// Extracted as a factory with injected cross-domain hooks: the metronome
// input (a tempo edit is a session change despite living in the excluded
// metronome area), the projection window (closed with the app), and the
// save operation the modal's Save button triggers.

// The saved state lives in inputs (sliders, selects, number fields) and
// in buttons (loop, direction, note lengths, channel toggles…). Delegated
// listeners catch the user's edits wherever they happen; programmatic
// assignments (`.value =` during a load or a reset) fire no DOM event, so
// the restore paths never leave a false trace. The transform/crop panels
// only hold a live preview: the session image changes when their Apply
// button is clicked (targeted marks in main.js).
const SAVED_CONTROL_CONTAINERS = '#controls, .synth-block';
const NON_SAVED_CONTAINERS = '#transform-panel, #crop-bar, #metronome, #language-switcher';

// Saved-state buttons inside the synth cards emit clicks, not input/change
// events. The transport and other non-saved actions are excluded; the
// mode-arming zone tools are too (the actual zone commit is marked where
// the zones are sent to the backend), as are the two section titles that are
// controls (Zones highlight, Scale hover-note).
const NON_SAVED_SYNTH_BUTTONS = [
    '.synth-play', '.synth-rewind', '.synth-step-forward',
    '.synth-eye-btn', '.synth-toggle-menu', '.synth-zones-title',
    '.synth-scale-title',
    '.synth-add-zone-btn', '.synth-lasso-add-zone-btn',
    '.synth-magic-wand-add-zone-btn', '.synth-remove',
    '.synth-color-disc', '.synth-color-picker', '.synth-menu',
].join(',');

export function createSessionState({
    getMetronomeInput, isProjectionOpen, closeProjection, saveSession,
    hasSaveableContent = () => false,
    onDirtyChange = () => {},
    // Called on every tracked edit, not only on the dirty transition: the
    // crash recovery follows the document continuously (session/recovery.js).
    onEdit = () => {},
}) {
    const { getVersion } = window.__TAURI__.app;
    const { getCurrentWindow } = window.__TAURI__.window;

    const unsavedModal = document.querySelector('#session-unsaved-modal');
    const unsavedModalMessage = document.querySelector('#session-unsaved-message');
    const unsavedSaveBtn = document.querySelector('#session-unsaved-save');
    const unsavedDiscardBtn = document.querySelector('#session-unsaved-discard');
    const unsavedCancelBtn = document.querySelector('#session-unsaved-cancel');

    let currentPath = null;
    let currentName = null;
    let dirty = false;
    let updateVersion = null; // newer release available (js/core/updater.js)
    let suppress = false;   // disables tracking while a load rebuilds the UI
    let allowClose = false; // set once the close outcome is settled

    // Mirrors the configured window title ("Wysiwyl <version>"), extended
    // with an update marker (right after the version), the loaded session's
    // name and a "*" while changes are unsaved.
    async function refreshTitle() {
        let title = 'Wysiwyl';
        try {
            title = `Wysiwyl ${await getVersion()}`;
        } catch (err) {
            // Fall back to the plain name
        }
        if (updateVersion) title += ` — ${t('update.titleBadge', { version: updateVersion })}`;
        if (currentName) title += ` — ${currentName}`;
        if (dirty) title += ' *';
        try {
            await getCurrentWindow().setTitle(title);
        } catch (err) {
            console.error('Error while updating the window title:', err);
        }
    }

    // Called by the updater after each check: a version string marks the
    // title, `null` clears it. Kept here so the title has a single owner.
    function setUpdateAvailable(version) {
        if (updateVersion === version) return;
        updateVersion = version || null;
        refreshTitle();
    }

    function setDirty(value) {
        if (dirty === value) return;
        dirty = value;
        refreshTitle();
        onDirtyChange(dirty);
    }

    function markDirty() {
        // Every tracked change — whether the flag was already set or not — is
        // a candidate for the crash-recovery snapshot (session/recovery.js):
        // several modules call this directly (projection effect, zones mode),
        // and the dirty flag only flips once.
        if (!suppress) onEdit();
        if (suppress || dirty) return;
        dirty = true;
        refreshTitle();
        onDirtyChange(dirty);
    }

    // A dirty document that cannot be saved (no image, or no synth) is
    // abandoned without prompting: the save prompt would have nothing to
    // offer. The same predicate gates the save button and the Open
    // confirmation in main.js.
    function canSave() {
        return dirty && hasSaveableContent();
    }

    function setPath(path) {
        currentPath = path;
        currentName = path ? sessionNameFromPath(path) : null;
        refreshTitle();
    }

    // Names a document that has no session file yet (a new document started
    // from an image): the title bar shows it until the first save gives the
    // session a path of its own.
    function setDocumentName(name) {
        currentName = name || null;
        refreshTitle();
    }

    // ---- Unsaved-changes modal ----
    // Focus, Tab trapping, Escape and the exclusive modal shortcut scope are
    // handled by core/modal.js. Initial focus lands on Cancel: the safe,
    // non-committing choice.
    //
    // Two entry points share the modal: the window-close confirmation (no
    // pending decision — Save/Discard proceed with the close) and
    // confirmDiscard(), awaited before an Open that would replace the
    // current document.
    let pendingResolve = null;

    function showModal() {
        // A close request takes precedence over a pending Open: abort the
        // Open (its promise resolves false) instead of letting the modal's
        // buttons act on it.
        if (pendingResolve) {
            const resolve = pendingResolve;
            pendingResolve = null;
            resolve(false);
        }
        unsavedModalMessage.textContent = currentName
            ? t('session.unsavedMessage', { name: currentName })
            : t('session.unsavedMessageUntitled');
        openModal(unsavedModal, {
            initialFocus: unsavedCancelBtn,
            onRequestClose: () => settle(false),
        });
    }

    function hideModal() {
        closeModal(unsavedModal);
    }

    // Settles the pending decision, or the close flow when there is none.
    function settle(proceed) {
        const resolve = pendingResolve;
        pendingResolve = null;
        hideModal();
        if (resolve) resolve(proceed);
        else if (proceed) proceedWithClose();
    }

    // Asks whether to save the current session before it is replaced by an
    // Open. Resolves true when the caller may proceed (saved or discarded),
    // false when the user cancels or the Save As dialog is canceled.
    function confirmDiscard(message) {
        unsavedModalMessage.textContent = message;
        return new Promise((resolve) => {
            pendingResolve = resolve;
            openModal(unsavedModal, {
                initialFocus: unsavedCancelBtn,
                onRequestClose: () => settle(false),
            });
        });
    }

    // Destroys the projection mirror, then closes the main window. The
    // mirror is bypassed directly (its close-requested handler would
    // needlessly report back to a dying window).
    async function proceedWithClose() {
        allowClose = true;
        hideModal();
        await closeProjection();
        try {
            await getCurrentWindow().close();
        } catch (err) {
            console.error('Error while closing the main window:', err);
        }
    }

    // ---- Delegated dirty tracking ----
    function markDirtyFromInputEvent(e) {
        if (suppress) return;
        const target = e.target;
        if (!(target instanceof Element)) return;
        // The tempo is part of the session, though its field lives inside
        // the (otherwise excluded) metronome area
        if (target === getMetronomeInput()) {
            markDirty();
            return;
        }
        if (target.closest(NON_SAVED_CONTAINERS)) return;
        if (target.closest(SAVED_CONTROL_CONTAINERS)) markDirty();
    }
    document.addEventListener('input', markDirtyFromInputEvent, true);
    document.addEventListener('change', markDirtyFromInputEvent, true);

    document.addEventListener('click', (e) => {
        if (suppress) return;
        if (!(e.target instanceof Element)) return;
        const btn = e.target.closest('button');
        if (!btn) return;
        if (btn.closest(NON_SAVED_CONTAINERS)) return;
        if (btn.closest('.synth-block') && !btn.closest(NON_SAVED_SYNTH_BUTTONS)) {
            markDirty();
        }
    }, true);

    // ---- Unsaved-changes modal ----
    unsavedSaveBtn.addEventListener('click', async () => {
        // A canceled Save As (first save) cancels the pending action
        if (await saveSession()) settle(true);
        else settle(false);
    });
    unsavedDiscardBtn.addEventListener('click', () => settle(true));
    unsavedCancelBtn.addEventListener('click', () => settle(false));

    // ---- Close confirmation ----
    // Closing the main window closes the projection too: without this the
    // app would live on with a mirror whose source of events is gone. A
    // session that can actually be saved (image + synth + unsaved changes)
    // first asks for a decision (Save / Discard / Cancel): the mirror is
    // only destroyed once the outcome is settled, so a canceled close
    // leaves the whole setup intact. A dirty document with nothing worth
    // saving is abandoned without a prompt.
    getCurrentWindow().onCloseRequested(async (event) => {
        if (canSave() && !allowClose) {
            event.preventDefault();
            showModal();
            return;
        }
        if (!isProjectionOpen()) return;
        await closeProjection();
        // No preventDefault: the main window then closes normally
    });

    return {
        markDirty,
        setDirty,
        setPath,
        setDocumentName,
        setUpdateAvailable,
        refreshTitle,
        getPath: () => currentPath,
        getDocumentName: () => currentName,
        isDirty: () => dirty,
        canSave,
        beginRestore: () => { suppress = true; },
        endRestore: () => { suppress = false; },
        showModal,
        hideModal,
        confirmDiscard,
    };
}

// Whether a session has the minimum content a .wysiwyl file can hold: an
// image and at least one synth. Pure, no DOM (the caller probes the UI).
export function sessionHasContent({ hasImage, synthCount }) {
    return !!hasImage && synthCount > 0;
}

// Whether saving makes sense right now: there is saveable content and the
// document holds unsaved changes. Drives the save button and the discard
// prompts (close / open another file).
export function canSaveSession({ hasImage, synthCount, dirty }) {
    return sessionHasContent({ hasImage, synthCount }) && !!dirty;
}

// Session file naming: the display name shown in the title bar and the
// unsaved-changes dialog. Pure, no DOM.

// Extracts the display name of a session from its file path: the file
// base name without the .wysiwyl (or legacy .soundmap) extension.
export function sessionNameFromPath(path) {
    const base = path.split(/[\\/]/).pop() || '';
    return base.replace(/\.(wysiwyl|soundmap)$/i, '') || base;
}

// Display name of a new document started from an image: the file's base
// name without its extension. The title bar shows it until the session is
// saved and gets a file name of its own.
export function imageNameFromFileName(fileName) {
    const base = (fileName || '').split(/[\\/]/).pop() || '';
    return base.replace(/\.[^.]+$/, '') || base;
}
