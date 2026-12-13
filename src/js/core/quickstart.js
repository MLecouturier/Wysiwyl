// ==========================================================================
// Quickstart guide
// ==========================================================================
//
// A five-slide carousel that introduces the app (load an image, add a synth,
// draw zones, multiply the synths, play). It opens on the first launch and
// again after every update — that is, as long as the config key
// `quickstart_dismissed_version` is empty or differs from the running
// version — and can be reopened at any time from the footer's book button.
//
// The markup is static in src/templates/quickstart.html; this module only
// shows/hides slides, moves the dots and swaps the last button's label, so
// every text stays in the locale files (applyTranslations fills it on a
// language change too).
//
// The dismissed version lives in the config file so it survives restarts and
// is written from the app itself (set_quickstart_dismissed_version). The
// current version comes from the Tauri app API, like the window title
// (js/session/session.js).

import { t, applyTranslations } from './i18n.js';
import { openModal, closeModal, whenModalsClosed } from './modal.js';
import { registerShortcut, SCOPE } from './shortcuts.js';
import { getTemplate } from './templates.js';

/// Should the guide open at startup? Shown when nothing was dismissed yet
/// (empty key) or when the dismissed version is not the running one — so an
/// update brings the guide back once. Pure, unit-tested.
export function shouldShowQuickstart({ dismissed = '', current = '' } = {}) {
    if (!current) return true; // no version to compare: show rather than hide
    return dismissed !== current;
}

/// Index of the slide to show after a move, clamped to the carousel's bounds
/// (the arrows never wrap). Pure, unit-tested.
export function clampStep(index, count) {
    if (count <= 0) return 0;
    return Math.max(0, Math.min(index, count - 1));
}

/// i18n key of the main action button: "Next" until the end, then "Finish".
/// Pure, unit-tested.
export function nextLabelKey(index, count) {
    return index >= count - 1 ? 'quickstart.finish' : 'quickstart.next';
}

/// Reads the running version from the Tauri app API (already allowed by the
/// default capabilities). Falls back to an empty string, which shows the
/// guide: a missing version must never hide it.
async function readVersion() {
    try {
        return await window.__TAURI__.app.getVersion();
    } catch (err) {
        console.error('Error while reading the app version:', err);
        return '';
    }
}

/// Wires the guide. `config` is the get_config payload (or a promise of it):
/// its `quickstart_dismissed_version` decides whether the startup opening
/// happens. Mounts the template in the document if it is not there yet.
export function initQuickstart({ config = {} } = {}) {
    const { invoke } = window.__TAURI__.core;

    let overlay = document.querySelector('.quickstart-modal');
    if (!overlay) {
        overlay = getTemplate('quickstart');
        document.body.appendChild(overlay);
        // The template is mounted after the startup translations ran: fill
        // its texts (a later language change re-applies them document-wide).
        applyTranslations(overlay);
    }

    const slides = Array.from(overlay.querySelectorAll('.quickstart-slide'));
    const dots = Array.from(overlay.querySelectorAll('.quickstart-dot'));
    const prevBtn = overlay.querySelector('.quickstart-prev');
    const nextBtn = overlay.querySelector('.quickstart-next');
    const closeBtn = overlay.querySelector('.quickstart-close');
    const dismissCheck = overlay.querySelector('.quickstart-dismiss-check');
    const count = slides.length;

    let step = 0;
    let open = false;
    let dismissed = '';
    let current = '';

    function render() {
        slides.forEach((slide, i) => slide.classList.toggle('hidden', i !== step));
        dots.forEach((dot, i) => {
            dot.classList.toggle('active', i === step);
            dot.setAttribute('aria-current', i === step ? 'true' : 'false');
            dot.setAttribute('aria-label', t('quickstart.goToStep', { step: i + 1, total: count }));
        });
        prevBtn.disabled = step === 0;
        nextBtn.textContent = t(nextLabelKey(step, count));
    }

    function goTo(index) {
        step = clampStep(index, count);
        render();
    }

    function save(dismissedVersion) {
        dismissed = dismissedVersion || '';
        // The config write is the persistence; a failure only costs the
        // startup opening, so it is reported and stepped over.
        invoke('set_quickstart_dismissed_version', { version: dismissedVersion })
            .catch(err => console.error('Error while saving the quickstart flag:', err));
    }

    function show() {
        if (open) return;
        open = true;
        goTo(0);
        // A manually reopened guide still reflects the stored choice.
        dismissCheck.checked = dismissed === current && current !== '';
        openModal(overlay, { initialFocus: nextBtn, onRequestClose: hide });
    }

    function hide() {
        if (!open) return;
        open = false;
        closeModal(overlay);
    }

    // Startup opening: only when the version was not dismissed, and never on
    // top of another modal (the update one, typically): the opening waits for
    // the modal stack to empty.
    function openAtStartup() {
        if (!shouldShowQuickstart({ dismissed, current })) return;
        whenModalsClosed(() => show());
    }

    prevBtn.addEventListener('click', () => goTo(step - 1));
    nextBtn.addEventListener('click', () => {
        if (step >= count - 1) hide();
        else goTo(step + 1);
    });
    closeBtn.addEventListener('click', hide);
    dots.forEach((dot, i) => dot.addEventListener('click', () => goTo(i)));
    overlay.addEventListener('click', (e) => { if (e.target === overlay) hide(); });

    // Checked = never show again for this version; unchecked = show again on
    // the next launch, including after a manual reopening.
    dismissCheck.addEventListener('change', () => {
        // No version read yet (a click in the first milliseconds): clearing
        // the key is the safe outcome, the guide shows again.
        save(dismissCheck.checked ? (current || null) : null);
    });

    // The footer button always opens the guide, whatever the checkbox says.
    document.querySelector('#show-quickstart-btn')?.addEventListener('click', show);

    // Arrow keys: modal scope only, so the image editor's own arrow bindings
    // stay out of the way while the guide is open.
    registerShortcut({
        id: 'quickstart-prev', key: 'ArrowLeft', scope: SCOPE.MODAL,
        when: () => open, run: () => goTo(step - 1),
    });
    registerShortcut({
        id: 'quickstart-next', key: 'ArrowRight', scope: SCOPE.MODAL,
        when: () => open, run: () => { if (step < count - 1) goTo(step + 1); },
    });

    render();

    window.addEventListener('locale-changed', render);

    // A failed config read shows the guide (treat it as "never dismissed").
    Promise.all([Promise.resolve(config).catch(() => ({})), readVersion()])
        .then(([loaded, version]) => {
            dismissed = (loaded && loaded.quickstart_dismissed_version) || '';
            current = version;
            openAtStartup();
        })
        .catch(err => {
            console.error('Error while initializing the quickstart guide:', err);
        });
}
