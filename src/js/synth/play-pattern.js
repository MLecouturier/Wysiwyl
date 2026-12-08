// Play pattern model (pure, DOM-free): which steps of a synth's own tempo
// play a pixel. A pattern is a whole number of N-step sections (N being the
// global time signature's numerator), never longer than 16 steps, and always
// holds at least one checked step. The Rust backend owns the same rules and
// remains the source of truth; these helpers drive the card's grid and are
// unit-tested without a DOM.

export const MAX_PATTERN_LENGTH = 16;

// Numerator of the current time signature, clamped to the supported 1–16.
export function patternNumerator(value) {
    const n = Math.trunc(Number(value));
    return Number.isFinite(n) ? Math.min(Math.max(n, 1), MAX_PATTERN_LENGTH) : 4;
}

// Most sections a pattern can hold for that numerator: floor(16 / N).
export function maxSections(numerator) {
    return Math.floor(MAX_PATTERN_LENGTH / patternNumerator(numerator));
}

// Every valid total length for that numerator, in steps:
// N, 2N, 3N… up to 16 (N = 4 → [4, 8, 12, 16], N = 5 → [5, 10, 15]).
export function patternLengths(numerator) {
    const n = patternNumerator(numerator);
    return Array.from({ length: maxSections(n) }, (_, i) => n * (i + 1));
}

function checkedCount(steps) {
    return steps.reduce((count, checked) => count + (checked ? 1 : 0), 0);
}

// Restores the invariant against a numerator: at most one whole number of
// N-step sections, at least one section, at least one checked step. Used on
// restored state before it is rendered.
export function normalizePattern(pattern, numerator) {
    const n = patternNumerator(numerator);
    const source = pattern && typeof pattern === 'object' ? pattern : {};
    const input = Array.isArray(source.steps)
        ? source.steps.slice(0, MAX_PATTERN_LENGTH).map(Boolean)
        : [];
    const usable = Math.floor(input.length / n) * n;
    const steps = usable > 0 ? input.slice(0, usable) : Array(n).fill(false);
    if (checkedCount(steps) === 0) steps[0] = true;
    return {
        enabled: !!source.enabled,
        steps,
        sections: Math.max(1, steps.length / n),
    };
}

// A fresh pattern: one section of N steps, only the first one checked, and
// the option off until the user enables it.
export function defaultPattern(numerator) {
    const n = patternNumerator(numerator);
    const steps = Array(n).fill(false);
    steps[0] = true;
    return { enabled: false, steps, sections: 1 };
}

export function withEnabled(pattern, enabled, numerator) {
    return { ...normalizePattern(pattern, numerator), enabled: !!enabled };
}

// Adding is allowed while the total length stays within 16 steps.
export function canAddSection(pattern, numerator) {
    const n = patternNumerator(numerator);
    return normalizePattern(pattern, n).steps.length + n <= MAX_PATTERN_LENGTH;
}

// Appends a copy of the last section (checked steps included), or null when
// the 16-step limit would be exceeded.
export function addSection(pattern, numerator) {
    const n = patternNumerator(numerator);
    const base = normalizePattern(pattern, n);
    if (base.steps.length + n > MAX_PATTERN_LENGTH) return null;
    const last = base.steps.slice(base.steps.length - n);
    const steps = [...base.steps, ...last];
    return { enabled: base.enabled, steps, sections: steps.length / n };
}

// The first section is never removed.
export function canRemoveSection(pattern, numerator) {
    const n = patternNumerator(numerator);
    return normalizePattern(pattern, n).steps.length > n;
}

// Removes the last section, filled or not. When the remaining steps are all
// unchecked (the checked ones lived in the removed section), the first step
// is checked so the pattern can never be empty.
export function removeSection(pattern, numerator) {
    const n = patternNumerator(numerator);
    const base = normalizePattern(pattern, n);
    if (base.steps.length <= n) return null;
    const steps = base.steps.slice(0, base.steps.length - n);
    if (checkedCount(steps) === 0) steps[0] = true;
    return { enabled: base.enabled, steps, sections: steps.length / n };
}

// Toggles one step. Unchecking the last remaining checked step is refused
// (the UI flashes the step red and explains the rule); the pattern is then
// returned unchanged with `refused: true`.
export function toggleStep(pattern, numerator, index) {
    const base = normalizePattern(pattern, numerator);
    if (index < 0 || index >= base.steps.length) {
        return { pattern: base, refused: false };
    }
    if (base.steps[index] && checkedCount(base.steps) === 1) {
        return { pattern: base, refused: true };
    }
    const steps = base.steps.slice();
    steps[index] = !steps[index];
    return {
        pattern: { ...base, steps },
        refused: false,
    };
}
