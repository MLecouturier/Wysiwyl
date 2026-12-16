// Highlight model (pure, DOM-free): the three-state button of a synth card
// that paints, over the image, what the synth will play for every pixel.
//
// Off -> Note -> Rhythm -> Off. The state is ephemeral on purpose: it is a
// reading aid, never saved (not in the session, the config, the scenes nor
// the synth templates) and never sent to the projection window. Only one
// synth carries a highlight at a time, and only while it is the active card
// (see synth/highlight.js, which owns the button, the IPC call and the
// canvas and drives this store).
//
// Kept apart from the DOM module so the cycle, the exclusivity and the id
// renumbering are unit-tested without a browser (like play-pattern.js).

// The cycle order is the button's own: Off, Note, Rhythm, back to Off.
export const HIGHLIGHT_MODES = ['off', 'note', 'rhythm'];

// Material Symbols glyph of each state: the feature's palette when off, then
// a note for the note highlight, bars for the rhythm one.
const ICONS = { off: 'palette', note: 'music_note', rhythm: 'graphic_eq' };

// Tooltip / aria-label key of each state (both locales carry them).
const TITLE_KEYS = {
    off: 'synth.highlightOff',
    note: 'synth.highlightNote',
    rhythm: 'synth.highlightRhythm',
};

export function isHighlightMode(mode) {
    return HIGHLIGHT_MODES.includes(mode);
}

// The modes the control can reach, in cycle order. The rhythm picture only
// makes sense when there is a nuance to show (two note lengths or more) and
// when the pixel durations are what drives the reading: the play pattern turns
// steps into rests, so a duration map would describe a sequence the synth does
// not follow.
function reachableModes(rhythm) {
    return rhythm ? HIGHLIGHT_MODES : ['off', 'note'];
}

/// Whether a mode can be reached in the current playing context. `rhythm`
/// (default true) is false when the rhythm picture would say nothing: a single
/// note length paints one flat shade, and with the play pattern on the steps —
/// rests included — decide the reading.
export function isHighlightAvailable(mode, { rhythm = true } = {}) {
    return reachableModes(rhythm).includes(mode);
}

// The state a click on the control moves to, within the reachable modes.
export function nextHighlightMode(mode, { rhythm = true } = {}) {
    const modes = reachableModes(rhythm);
    const index = modes.indexOf(mode);
    // An unknown or temporarily unavailable state (the rhythm picture once it
    // stops making sense) counts as off: the cycle restarts on the first mode
    // shown, Note.
    return modes[(index < 0 ? 1 : index + 1) % modes.length];
}

export function highlightIcon(mode) {
    return ICONS[isHighlightMode(mode) ? mode : 'off'];
}

export function highlightTitleKey(mode) {
    return TITLE_KEYS[isHighlightMode(mode) ? mode : 'off'];
}

// Per-synth highlight state (id -> mode). Only non-off modes are stored, so
// the map is also the answer to "which synth is highlighted": at most one
// entry, enforced by `set`.
export function createHighlightStore() {
    const modes = new Map();

    const get = (id) => modes.get(Number(id)) ?? 'off';

    // Sets a synth's mode. Turning a mode on clears every other synth: one
    // highlight at a time (the card that receives it is the active one).
    const set = (id, mode) => {
        const key = Number(id);
        const next = isHighlightMode(mode) ? mode : 'off';
        modes.delete(key);
        if (next === 'off') return 'off';
        modes.clear();
        modes.set(key, next);
        return next;
    };

    const cycle = (id) => set(id, nextHighlightMode(get(id)));

    // A synth that stops being the active card loses its highlight.
    const forget = (id) => set(id, 'off');

    const clear = () => modes.clear();

    // Follows the id renumbering: `order` lists the previous ids top to
    // bottom, so the entry of the i-th synth moves to id i + 1 (see
    // cards.js's renumberSynthIds).
    const rekey = (order) => {
        const snapshot = new Map(modes);
        modes.clear();
        (order ?? []).forEach((oldId, index) => {
            const mode = snapshot.get(Number(oldId));
            if (mode) modes.set(index + 1, mode);
        });
    };

    // The highlighted synth, or null when the picture is off everywhere.
    const active = () => {
        const [entry] = modes;
        return entry ? { id: entry[0], mode: entry[1] } : null;
    };

    return {
        get,
        set,
        cycle,
        forget,
        clear,
        rekey,
        active,
        entries: () => [...modes],
        size: () => modes.size,
    };
}
