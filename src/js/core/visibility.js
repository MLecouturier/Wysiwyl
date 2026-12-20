// Viewer visibility: whether the app's windows can actually be seen.
//
// `document.hidden` alone is not enough on macOS: hiding the app (Cmd+H) or
// minimizing its window keeps the page "visible" for the web engine (a known
// gap measured in docs/perf-report.md, §4.5), so the platform window state
// completes the signal. The image LFOs use it to stop rendering when nothing
// can be seen — but only while nothing plays (see image/lfo.js): the
// processed image drives the synths, so a hidden window must never change
// the sound.

// A window counts as hidden when the page, the platform window or the dock
// state says so. Pure, so the rule is unit-tested without a browser.
export function isHiddenFrom({ documentHidden, visible, minimized }) {
    return !!(documentHidden || visible === false || minimized === true);
}

// Polling interval of the platform state, in milliseconds. A window going
// away changes little for the app; one probe per second is cheap and catches
// the states the page itself does not report.
export const VISIBILITY_POLL_MS = 1000;

// Watches the main window's visibility and calls `onChange(hidden)` whenever
// it flips. `probe()` is exposed for the tests: the default reader goes
// through the Tauri window API and falls back to `document.hidden` alone
// when the API is unavailable (a plain page, the projection window).
export function createVisibilityWatcher({
    onChange = () => {},
    pollMs = VISIBILITY_POLL_MS,
    readPlatform = defaultPlatformState,
} = {}) {
    let hidden = false;
    let started = false;

    async function probe() {
        const documentHidden = typeof document !== 'undefined' && !!document.hidden;
        let platform = null;
        try {
            platform = await readPlatform();
        } catch {
            platform = null;
        }
        const next = isHiddenFrom({
            documentHidden,
            visible: platform ? platform.visible : undefined,
            minimized: platform ? platform.minimized : undefined,
        });
        if (next === hidden) return hidden;
        hidden = next;
        onChange(hidden);
        return hidden;
    }

    function start() {
        if (started || typeof window === 'undefined') return;
        started = true;
        const report = (err) => console.error('Error while probing the window visibility:', err);
        const probeNow = () => { probe().catch(report); };
        probeNow();
        setInterval(probeNow, pollMs);
        document.addEventListener('visibilitychange', probeNow);
        // Showing the window gives it the focus back: probing then (rather
        // than waiting for the next tick) resumes the modulation at once.
        try {
            window.__TAURI__.window.getCurrentWindow().onFocusChanged(probeNow);
        } catch {
            // No window API (a plain page): the page event is all we have.
        }
    }

    return {
        start,
        probe,
        isHidden: () => hidden,
    };
}

// Platform state of the current window, through Tauri.
export async function defaultPlatformState() {
    const win = window.__TAURI__.window.getCurrentWindow();
    const [visible, minimized] = await Promise.all([win.isVisible(), win.isMinimized()]);
    return { visible, minimized };
}
