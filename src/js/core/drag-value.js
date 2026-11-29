// ==========================================================================
// Vertical click-and-drag for numeric inputs
// ==========================================================================
// Gives a numeric input a "scrub" gesture: pressing it and dragging
// vertically adjusts its value, mirroring the LFO graphs' horizontal drag
// (image/lfo.js). The gesture is *relative* — the value only moves once the
// pointer has travelled past DRAG_THRESHOLD, and then follows the pointer's
// displacement from the press point — so a plain click never changes the
// value and a drag never jumps to the cursor.
//
// The value is previewed live in the input while dragging; the backend is
// only told on release (the input's own `change` listener runs then), so a
// whole gesture costs a single commit.

// Pixels of vertical travel that span an input's whole [min, max] range.
// Independent of the element's size: these fields are only ~2.5–3.5rem
// wide, so mapping the range onto the element itself would be far too fast.
export const DRAG_TRAVEL = 200;

// Vertical travel (px) the pointer must cover before a press turns into a
// drag. Below it the gesture stays a plain click and leaves the value
// untouched.
const DRAG_THRESHOLD = 3;

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

// Value reached after dragging `dy` pixels (up is positive) from `start`.
// The displacement is mapped linearly onto [min, max] over `travel`,
// snapped to `step` *anchored on the starting value* — the same grid the
// mouse wheel walks — so a typed off-grid value is preserved, then clamped.
export function computeDragValue(start, dy, min, max, step, travel = DRAG_TRAVEL) {
    const raw = start + (dy / travel) * (max - min);
    const snapped = start + Math.round((raw - start) / step) * step;
    return clamp(snapped, min, max);
}

// Parses an input's current value, falling back to `defaultValue` when it is
// empty or not a finite number (the program number is blank until a program
// is known, for instance).
function readValue(input, defaultValue) {
    const n = Number(input.value);
    return input.value !== '' && Number.isFinite(n) ? n : defaultValue;
}

// Wires the vertical drag onto a numeric input. `min`/`max`/`step` mirror
// the input's HTML attributes (read from them when omitted); `defaultValue`
// is the value a drag starts from when the field is empty. `onPreview` is
// called with each live value (e.g. to refresh a mirrored bar); the committed
// value is sent by the input's own `change` listener on release.
export function attachVerticalDrag(input, options = {}) {
    const min = options.min ?? (input.min === '' ? 0 : Number(input.min));
    const max = options.max ?? (input.max === '' ? 100 : Number(input.max));
    const step = options.step ?? (Number(input.step) || 1);
    const defaultValue = options.defaultValue ?? min;
    const onPreview = options.onPreview;

    let dragging = false;
    let moved = false;
    let startY = 0;
    let startValue = 0;

    input.addEventListener('pointerdown', (e) => {
        if (input.disabled || e.button !== 0) return;
        e.preventDefault(); // no text selection while scrubbing
        input.focus({ preventScroll: true });
        dragging = true;
        moved = false;
        startY = e.clientY;
        startValue = readValue(input, defaultValue);
        input.setPointerCapture(e.pointerId);
    });

    input.addEventListener('pointermove', (e) => {
        if (!dragging) return;
        const dy = startY - e.clientY; // up is positive
        if (!moved) {
            if (Math.abs(dy) < DRAG_THRESHOLD) return;
            moved = true;
        }
        const value = computeDragValue(startValue, dy, min, max, step, options.travel);
        input.value = String(value);
        onPreview?.(value);
    });

    const endDrag = (e) => {
        if (!dragging) return;
        dragging = false;
        try { input.releasePointerCapture(e.pointerId); } catch { /* not captured */ }
        // A plain click (no threshold crossed) leaves the value untouched.
        if (moved) input.dispatchEvent(new Event('change'));
        moved = false;
    };
    input.addEventListener('pointerup', endDrag);
    input.addEventListener('pointercancel', endDrag);
}
