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

// Whether the backend clock must run: at least one LFO is enabled, the
// transport is active (a synth is playing or armed), and the window is either
// hidden or has lost the focus. The focus is the synchronous signal available
// at the very moment the app is hidden (Cmd+H fires the blur before the
// window is ordered out), so the clock is armed before the page may stop
// animating. Pure, unit-tested.
export function needsBackendClock({ anyEnabled, hidden, focused, transportActive }) {
    if (!anyEnabled || !transportActive) return false;
    return !!hidden || focused === false;
}

// Polling interval of the platform state, in milliseconds. A window going
// away changes little for the app; one probe per second is cheap and catches
// the states the page itself does not report.
export const VISIBILITY_POLL_MS = 1000;

// Watches the main window's visibility and focus, and calls
// `onChange(hidden)` whenever the visibility flips. `probe()` is exposed for
// the tests: the default reader goes through the Tauri window API and falls
// back to `document.hidden` alone when the API is unavailable (a plain page,
// the projection window).
export function createVisibilityWatcher({
    onChange = () => {},
    pollMs = VISIBILITY_POLL_MS,
    readPlatform = defaultPlatformState,
} = {}) {
    let hidden = false;
    // The main window owns the keyboard at startup: it is focused until the
    // platform says otherwise.
    let focused = true;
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
        // The focus is the only signal that is synchronous with the user's
        // action: Cmd+H blurs the window before ordering it out, so the
        // backend clock can be armed before the page stops animating. Losing
        // the focus also triggers a probe (the window may be visible but
        // occluded) and a late one, once the platform has settled.
        try {
            window.__TAURI__.window.getCurrentWindow().onFocusChanged(({ payload: next }) => {
                const changed = next !== focused;
                focused = next;
                if (changed) onChange(hidden);
                probeNow();
                if (!next) setTimeout(probeNow, 150);
            });
        } catch {
            // No window API (a plain page): the page event is all we have.
        }
    }

    return {
        start,
        probe,
        isHidden: () => hidden,
        isFocused: () => focused,
    };
}

// Platform state of the current window, through Tauri.
export async function defaultPlatformState() {
    const win = window.__TAURI__.window.getCurrentWindow();
    const [visible, minimized] = await Promise.all([win.isVisible(), win.isMinimized()]);
    return { visible, minimized };
}
