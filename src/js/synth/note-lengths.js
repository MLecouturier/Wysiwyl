// Note-length selection (pure, DOM-free): the two independent states the
// "Note lengths" zone of a synth card drives.
//
// - `normalLengths`: the normal-mode set. Several lengths are enabled and the
//   pixel's brightness picks one among them (the historical behaviour).
// - `patternLength`: the play pattern's single step length. While the pattern
//   drives the reading every step — rests included — lasts that long and the
//   brightness no longer picks a duration.
//
// Changing one mode never writes the other: leaving the play pattern restores
// the normal set exactly. The ternary division (triplets) is a global
// interpretation of every length, so it stays shared by both modes: the
// pattern's single step length is played as a triplet exactly like a
// normal-mode length would be. The Rust backend owns the same rules
// (`SynthConfig::pattern_length_or_shortest`, `shortest_note_length`) and
// remains the source of truth; these helpers drive the card's buttons and are
// unit-tested without a DOM, like play-pattern.js and highlight-model.js.

// The five lengths, shortest first: the template's button order and the
// backend's ranking (`NoteLength::rank`).
export const NOTE_LENGTHS = ['sixteenth', 'eighth', 'quarter', 'half', 'whole'];

export function isNoteLength(key) {
    return NOTE_LENGTHS.includes(key);
}

// A usable normal set: unknown keys dropped, duplicates removed, canonical
// order (shortest first, which makes `shortestLength` a simple read) and never
// empty — the UI always keeps at least one length enabled, like the backend's
// `normalize_note_lengths`.
export function normalizeLengths(lengths) {
    const known = new Set(Array.isArray(lengths) ? lengths.filter(isNoteLength) : []);
    const out = NOTE_LENGTHS.filter(key => known.has(key));
    return out.length > 0 ? out : ['quarter'];
}

// The shortest enabled length: the play pattern's step length until one has
// ever been picked for it.
export function shortestLength(lengths) {
    return normalizeLengths(lengths)[0];
}

// The duration of a play-pattern step: the length picked for the pattern, or
// the shortest of the normal set while none has been picked (the first
// activation pins it; the backend resolves a missing value the same way so a
// session saved before the field existed still reads correctly).
export function resolvePatternLength(normalLengths, patternLength) {
    return isNoteLength(patternLength) ? patternLength : shortestLength(normalLengths);
}

// The lengths the reading actually follows: the single step length while the
// play pattern drives it, the normal set otherwise.
export function effectiveLengths(normalLengths, patternLength, patternEnabled) {
    const normal = normalizeLengths(normalLengths);
    return patternEnabled ? [resolvePatternLength(normal, patternLength)] : normal;
}

// Result of clicking one length button, in the mode the card is in. The two
// states stay independent — a click in one mode never writes the other:
// - normal: the length toggles, except the last remaining one, which stays
//   checked (the set can never empty);
// - pattern: the clicked length becomes the only one, and clicking the active
//   one keeps it (a step always has exactly one length).
export function clickLength(state, key) {
    const normal = normalizeLengths(state.normalLengths);
    const patternLength = isNoteLength(state.patternLength) ? state.patternLength : null;
    if (!isNoteLength(key)) return { normalLengths: normal, patternLength };
    if (state.patternEnabled) return { normalLengths: normal, patternLength: key };
    if (!normal.includes(key)) {
        return { normalLengths: normalizeLengths([...normal, key]), patternLength };
    }
    if (normal.length === 1) return { normalLengths: normal, patternLength };
    return {
        normalLengths: normal.filter(length => length !== key),
        patternLength,
    };
}

// The two controls the play pattern makes inert: every step shares one length,
// so there is no brightness → length mapping left to reverse and no succession
// of different lengths to tie. Their stored values are left untouched, so they
// come back as they were when the pattern goes off.
export function patternDisablesControls(patternEnabled) {
    return { legato: !!patternEnabled, reverse: !!patternEnabled };
}
