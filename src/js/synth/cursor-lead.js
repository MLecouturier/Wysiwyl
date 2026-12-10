// Playback lead: draws a synth's playhead and its play-pattern step slightly
// ahead of the sound. The backend announces the next step through
// `synth-pixel-upcoming` with its absolute due instant (`due_at_ms`); this
// module converts it to local time through the calibrated clock (see
// clock-sync.js) and schedules the draw at `due - lead` on a lightweight
// requestAnimationFrame scheduler. The authoritative `synth-pixel-tick` (and
// `synth-play-pattern-step` on a rest) still corrects the display (the caller
// passes an idempotent `draw`), and the lead is disabled at 0.
//
// Shared by the main window and the projection mirror: each instance owns its
// own clock calibration (the two webviews have distinct `performance.now()`
// origins) and draws through its injected callback.

import { createClockSync } from '../core/clock-sync.js';

// The display may lead by at most this fraction of a step: it must stay on the
// announced step, never reach into the next one.
const MAX_LEAD_FRACTION = 0.9;

// Lead actually applied: the configured lead, capped so the display never
// anticipates more than a step. Pure, exported for unit tests.
export function boundedLead(leadMs, stepMs) {
    if (!Number.isFinite(stepMs) || stepMs <= 0) return 0;
    return Math.min(leadMs, MAX_LEAD_FRACTION * stepMs);
}

// Renumbering of an id-keyed map: `order` lists the old synth ids top to
// bottom, so an entry's new id is its position + 1. Ids absent from `order`
// (removed synths) are dropped, so a reused id starts from a clean slate.
// A non-array order is defensive and yields an empty map (full reset). Pure,
// exported for unit tests.
export function rekeyedMap(map, order) {
    const next = new Map();
    if (!Array.isArray(order)) return next;
    order.forEach((oldId, i) => {
        const value = map.get(oldId);
        if (value !== undefined) next.set(i + 1, value);
    });
    return next;
}

// `draw(id, cursor, w, h, patternStep)` is called to paint the announced
// step; it must be idempotent (no-op when the display already shows it).
// `cursor` is null when the next step is a rest (the playhead stays put) and
// `patternStep` is null when the synth's play pattern is disabled.
export function createCursorLead({ draw }) {
    const { listen } = window.__TAURI__.event;
    const clock = createClockSync();

    let leadMs = 0; // 0 = disabled (current behavior: the tick draws)
    let raf = 0;
    const pending = new Map(); // synthId -> { cursor, w, h, patternStep, drawAt }
    let lastSeq = new Map(); // synthId -> last announced seq

    // Lightweight scheduler: a single rAF loop drains the draws whose instant
    // has passed. rAF alone (no bare setTimeout) keeps the draw on the frame
    // timeline and is cheap while nothing is pending.
    function tick(now) {
        raf = 0;
        for (const [id, p] of pending) {
            if (now >= p.drawAt) {
                pending.delete(id);
                draw(id, p.cursor, p.w, p.h, p.patternStep);
            }
        }
        if (pending.size > 0) schedule();
    }

    function schedule() {
        if (!raf) raf = requestAnimationFrame(tick);
    }

    function onUpcoming(payload) {
        const { id, cursor, w, h, due_at_ms, step_ms, seq, pattern_step: patternStep } = payload;

        // Loss / reordering guard: a stale or repeated announcement for this
        // synth is dropped.
        const seen = lastSeq.get(id);
        if (seen !== undefined && seq <= seen) return;
        lastSeq.set(id, seq);

        if (leadMs <= 0) return; // disabled: the tick draws as before

        // `cursor` is null on a rest (the playhead stays on its pixel);
        // `pattern_step` is null when the pattern is disabled.
        const nextCursor = Number.isInteger(cursor) ? cursor : null;
        const nextPatternStep = Number.isInteger(patternStep) ? patternStep : null;
        if (nextCursor === null && nextPatternStep === null) return;

        const dueLocal = clock.rustToLocal(due_at_ms);
        if (dueLocal === null) return; // not calibrated yet: fall back
        if (!Number.isFinite(step_ms) || step_ms <= 0) return; // no usable bound

        // Bound the lead so the display never anticipates more than one step
        const lead = boundedLead(leadMs, step_ms);
        const drawAt = dueLocal - lead;
        // Arrived too late (or no positive lead left): fall back to the tick
        if (drawAt <= performance.now()) return;

        pending.set(id, { cursor: nextCursor, w, h, patternStep: nextPatternStep, drawAt });
        schedule();
    }

    function cancel(id) {
        pending.delete(id);
    }

    // Drops every pending draw and forgets the announcement sequences: a full
    // stop and a session / document load both rewind the backend counters, so
    // a stale high-water mark would otherwise swallow the new announcements.
    function cancelAll() {
        pending.clear();
        lastSeq.clear();
        if (raf) {
            cancelAnimationFrame(raf);
            raf = 0;
        }
    }

    // Follows a synth id renumbering (order = old ids, top to bottom): the
    // per-synth high-water marks move with their synth and the removed ids are
    // dropped, so a reused id never inherits a stale sequence. Pending draws
    // are keyed by the old ids: they would paint the wrong card/cell once the
    // DOM has renumbered, so they are dropped (the next announcement, with the
    // new ids, reschedules the lead).
    function rekey(order) {
        lastSeq = rekeyedMap(lastSeq, order);
        pending.clear();
    }

    function setLeadMs(ms) {
        leadMs = Number.isFinite(ms) && ms > 0 ? ms : 0;
        if (leadMs <= 0) cancelAll();
    }

    listen('synth-pixel-upcoming', (event) => onUpcoming(event.payload));

    return {
        setLeadMs,
        getLeadMs: () => leadMs,
        cancel,
        cancelAll,
        rekey,
        clock,
    };
}
