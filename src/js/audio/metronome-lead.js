// Metronome lead: lights the beat display (LED, ring, armed-synth pulse)
// slightly ahead of the sound, mirroring the synth cursor lead. The backend
// announces the next beat through `metronome-upcoming` with its absolute due
// instant (`due_at_ms`); this module converts it to local time through the
// calibrated clock (see core/clock-sync.js) and schedules the draw at
// `due - lead` on a lightweight requestAnimationFrame scheduler. The
// authoritative `metronome-tick` still corrects the display (the caller
// passes an idempotent `draw`), and the lead is disabled at 0.

import { createClockSync } from '../core/clock-sync.js';
import { boundedLead } from '../synth/cursor-lead.js';

// `draw(seq, beatInBar, beats)` paints a beat; it must be idempotent (no-op
// when the display already shows that beat). `seq` is the event sequence, a
// monotonic ordering key that survives a time-signature change (the beat
// index does not).
export function createMetronomeLead({ draw }) {
    const { listen } = window.__TAURI__.event;
    const clock = createClockSync();

    let leadMs = 0; // 0 = disabled (current behavior: the tick draws)
    let raf = 0;
    let pending = null; // { seq, beatInBar, beats, drawAt } or null

    // Lightweight scheduler: a single rAF loop paints the pending beat once
    // its instant has passed. rAF alone (no bare setTimeout) keeps the draw on
    // the frame timeline and is cheap while nothing is pending.
    function tick(now) {
        raf = 0;
        if (pending && now >= pending.drawAt) {
            const p = pending;
            pending = null;
            draw(p.seq, p.beatInBar, p.beats);
        }
        if (pending) schedule();
    }

    function schedule() {
        if (!raf) raf = requestAnimationFrame(tick);
    }

    function onUpcoming(payload) {
        const { seq, beat_in_bar: beatInBar, beats_per_bar: beats, due_at_ms, step_ms } = payload;

        if (leadMs <= 0) return; // disabled: the tick draws as before

        const dueLocal = clock.rustToLocal(due_at_ms);
        if (dueLocal === null) return; // not calibrated yet: fall back
        if (!Number.isFinite(step_ms) || step_ms <= 0) return; // no usable bound

        // Bound the lead so the LED never lights before the previous beat
        const lead = boundedLead(leadMs, step_ms);
        const drawAt = dueLocal - lead;
        // Arrived too late (or no positive lead left): fall back to the tick
        if (drawAt <= performance.now()) return;

        pending = { seq, beatInBar, beats, drawAt };
        schedule();
    }

    // Drops any pending draw: called on stop, and on (re)start where the
    // event sequence begins again at 0.
    function cancelAll() {
        pending = null;
        if (raf) {
            cancelAnimationFrame(raf);
            raf = 0;
        }
    }

    function setLeadMs(ms) {
        leadMs = Number.isFinite(ms) && ms > 0 ? ms : 0;
        if (leadMs <= 0) cancelAll();
    }

    listen('metronome-upcoming', (event) => onUpcoming(event.payload));

    return {
        setLeadMs,
        getLeadMs: () => leadMs,
        cancelAll,
        clock,
    };
}
