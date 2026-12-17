// Timing: note-length math and the elapsed-play chrono.



// Note-length timing helpers: the frontend mirror of the backend's
// length_beats / pick_note_length (metronome.rs). Pure, no DOM.

// Note-length values in beats.
export const NOTE_LENGTH_BEATS = {
    sixteenth: 0.25,
    eighth: 0.5,
    quarter: 1,
    half: 2,
    whole: 4,
};

// Ternary lengths are triplets: 3 in the time of 2, so each nominal
// value is multiplied by 2/3 (mirror of the backend's length_beats).
export const TERNARY_FACTOR = 2 / 3;

// Duration in beats of a note-length key, optionally as a triplet.
export function noteLengthBeats(key, ternary = false) {
    const base = NOTE_LENGTH_BEATS[key] ?? NOTE_LENGTH_BEATS.quarter;
    return ternary ? base * TERNARY_FACTOR : base;
}

// Duration in compact clock form: 0:42, 1:23, 1:02:03 (whole seconds,
// locale-independent digits).
export function formatDurationClock(totalSeconds) {
    const total = Math.round(totalSeconds);
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    const s = total % 60;
    const mm = String(m).padStart(2, '0');
    const ss = String(s).padStart(2, '0');
    return h > 0 ? `${h}:${mm}:${ss}` : `${m}:${ss}`;
}

// Number of play-pattern steps that play nothing before `pixelCount` pixels
// have been played. The backend restarts the pattern index on every start
// (`arm_synth_playback`) and a rest consumes a step without moving the pixel
// cursor (see `play_pattern_gate` in metronome.rs): the pass walks whole
// cycles until the last pixel, plus the steps needed to reach the remaining
// plays of the current cycle. Trailing rests are not counted — a one-shot
// reading stops on its last played pixel.
export function patternRestSteps(steps, pixelCount) {
    if (!Array.isArray(steps) || steps.length === 0 || pixelCount <= 0) return 0;
    const count = steps.length;
    let perCycle = 0;
    for (const plays of steps) if (plays) perCycle++;
    // Defensive: the backend then plays the first step only, and the UI never
    // lets a pattern lose its last checked step.
    if (perCycle === 0) return 0;

    let rests = Math.floor(pixelCount / perCycle) * (count - perCycle);
    const partial = pixelCount % perCycle;
    if (partial > 0) {
        let plays = 0;
        let walked = 0;
        for (let i = 0; i < count && plays < partial; i++) {
            walked++;
            if (steps[i]) plays++;
        }
        rests += walked - partial;
    }
    return rests;
}

// Total duration, in metronome beats, of the pixels a synth will travel
// over: for every selected pixel the brightness level picks a length among
// the enabled ones (exact mirror of the backend's pick_note_length), then
// the sum is divided by the synth's tempo ratio. `lengthsBeats` must be
// already ordered the way the brightness bands map onto it (the caller
// applies the reversal). Muted pixels count too — a silence occupies the
// duration of the note it would have played.
//
// `pattern` (the synth's play pattern) adds one step per rest: a rest sounds
// nothing but still consumes one step of the synth's own tempo. `patternStep`
// is that step's duration in beats: the play pattern's single length while it
// drives the reading (every step lasts it, rests included), one beat otherwise
// (the backend's historical fixed step). It lengthens the pass exactly like a
// played pixel would.
export function zonesTotalBeats(zones, processedPixels, lengthsBeats, ratio, pattern = null, patternStep = 1) {
    if (!processedPixels || zones.length === 0 || lengthsBeats.length === 0) return 0;
    const n = lengthsBeats.length;
    const { width: pw, rgba } = processedPixels;
    let total = 0;
    let pixels = 0;

    for (const z of zones) {
        for (const r of z.runs) {
            for (let col = r.x0; col <= r.x1; col++) {
                const i = (r.y * pw + col) * 4;
                if (i + 2 >= rgba.length) continue; // torn zone edge
                const luma = 0.299 * rgba[i] + 0.587 * rgba[i + 1] + 0.114 * rgba[i + 2];
                const level = Math.round(luma / 255 * 127);
                const idx = Math.min(Math.floor(level * n / 128), n - 1);
                total += lengthsBeats[idx];
                pixels++;
            }
        }
    }
    if (pattern?.enabled) total += patternRestSteps(pattern.steps, pixels) * patternStep;
    return total / (ratio || 1);
}

// LFO wavelength ↔ metronome time. One tick is one metronome beat, so a
// cycle of `freq` Hz lasts `freqToTicks` beats at `bpm`. Pure, no DOM.
export function freqToTicks(freq, bpm) {
    return bpm / (60 * freq);
}

export function ticksToFreq(ticks, bpm) {
    return bpm / (60 * ticks);
}

// Elapsed-play timer displayed next to the metronome: starts counting
// with the first synthesizer that plays and freezes when none plays
// anymore. Pause/resume semantics — later play sessions keep accumulating
// on top of the frozen time; only the reset button zeroes it.
//
// Extracted from main.js and decoupled from the DOM/musical state: the
// caller injects the display element, the reset button and the
// "is anything playing?" probe, which keeps the timer testable.

// Formats a duration as mm:ss, switching to h:mm:ss once past the hour.
export function formatChronoTime(ms) {
    const totalSeconds = Math.floor(ms / 1000);
    const hours = Math.floor(totalSeconds / 3600);
    const minutes = Math.floor((totalSeconds % 3600) / 60);
    const seconds = totalSeconds % 60;
    const mm = String(minutes).padStart(2, '0');
    const ss = String(seconds).padStart(2, '0');
    return hours > 0 ? `${hours}:${mm}:${ss}` : `${mm}:${ss}`;
}

// Creates a chrono bound to a display element. `isPlaying` is called to
// probe the play state on every `sync()`. `resetButton` is optional.
export function createChrono({
    display,
    resetButton,
    isPlaying,
    now = () => performance.now(),
    raf = (cb) => requestAnimationFrame(cb),
    caf = (id) => cancelAnimationFrame(id),
}) {
    let elapsedMs = 0;      // time accumulated across play sessions
    let runningSince = null; // timestamp while running, else null
    let rafId = null;        // pending requestAnimationFrame handle

    // Total time to display: everything accumulated plus the current run
    const totalMs = () =>
        elapsedMs + (runningSince !== null ? now() - runningSince : 0);

    const render = () => {
        display.textContent = formatChronoTime(totalMs());
    };

    // The rAF loop only lives while a synth plays: each frame repaints the
    // readout then reschedules itself (nothing ticks in the background at
    // rest — the frozen value stays as-is on screen).
    const tick = () => {
        render();
        rafId = raf(tick);
    };

    // Starts counting when the first synth starts playing, freezes the
    // readout when the last one stops (keeping the accumulated time for
    // the next play session). Guarded, so repeated calls while the state
    // is unchanged are no-ops.
    function sync() {
        const playing = isPlaying();
        if (playing && runningSince === null) {
            runningSince = now();
            rafId = raf(tick);
        } else if (!playing && runningSince !== null) {
            elapsedMs += now() - runningSince;
            runningSince = null;
            caf(rafId);
            rafId = null;
            render();
        }
    }

    function reset() {
        elapsedMs = 0;
        if (runningSince !== null) runningSince = now();
        render();
    }

    resetButton?.addEventListener('click', reset);
    render(); // 00:00 at startup

    return { sync, reset, totalMs, render };
}
