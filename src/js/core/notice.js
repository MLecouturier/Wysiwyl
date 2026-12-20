// Transient notice: a short status line over the viewer (crash recovery,
// ...). One element and one timer: a new notice replaces the previous one,
// which disappears on its own. The element (#app-notice) and its styling
// live in index.html and scss/components/_notice.scss; only `.hidden` shows
// or hides it, like every other live element.

// How long a notice stays on screen, in milliseconds.
export const NOTICE_DURATION_MS = 6000;

let hideTimer = null;

// Shows `text` for NOTICE_DURATION_MS. A no-op without the element (a page
// that does not carry the notice markup, e.g. the projection window).
export function showNotice(text, { durationMs = NOTICE_DURATION_MS } = {}) {
    const el = document.querySelector('#app-notice');
    if (!el) return;
    el.textContent = text;
    el.classList.remove('hidden');
    if (hideTimer) clearTimeout(hideTimer);
    hideTimer = setTimeout(() => {
        hideTimer = null;
        el.classList.add('hidden');
    }, durationMs);
}

// Hides the notice right away (the app closes, or it is no longer true).
export function hideNotice() {
    if (hideTimer) {
        clearTimeout(hideTimer);
        hideTimer = null;
    }
    document.querySelector('#app-notice')?.classList.add('hidden');
}
