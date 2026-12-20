// Geometry: the exact zone model (run-length connected components)
// and the shared canvas rendering helpers.



// Exact zone model, frontend twin of the Rust `zone` module: a synth's
// selection is a list of disjoint connected components ("zones"),
// each stored as horizontal runs of cells ({y, x0, x1}, closed
// interval). Contiguous zones fuse (edge adjacency); a zone split by an
// erase keeps its creation order for every fragment. That order is the
// canonical "zone by zone" reading order, alongside the top-left
// corner as the tie-break.

// Monotonic creation-order counter; seeded from a loaded session or a
// backend grid change so new zones never collide with restored ones.
let orderCounter = 1;

export function nextZoneOrder() {
    return orderCounter++;
}

// Seeds the counter past every order already in use.
export function seedZoneOrder(zones) {
    let max = 0;
    for (const z of zones) {
        if (Number.isFinite(z?.order) && z.order > max) max = z.order;
    }
    orderCounter = max + 1;
}

// Builds a rect zone directly from its geometry (no cell enumeration:
// a select-all on a large grid must not materialize millions of keys).
export function rectZone(x, y, w, h, order = nextZoneOrder()) {
    const runs = [];
    for (let row = y; row < y + h; row++) {
        runs.push({ y: row, x0: x, x1: x + w - 1 });
    }
    return { order, runs };
}

// The cells of a zone list, as "col,row" keys.
export function zoneCellSet(zones) {
    const cells = new Set();
    for (const z of zones) {
        for (const r of z.runs) {
            for (let col = r.x0; col <= r.x1; col++) {
                cells.add(`${col},${r.y}`);
            }
        }
    }
    return cells;
}

// True when the zone covers the cell (col, row).
export function zoneContains(zone, col, row) {
    return zone.runs.some(r => r.y === row && col >= r.x0 && col <= r.x1);
}

// True when any cell of the zone lies inside the rectangle.
export function zoneIntersectsRect(zone, rect) {
    return zone.runs.some(r =>
        r.y >= rect.y && r.y < rect.y + rect.h &&
        r.x0 < rect.x + rect.w && r.x1 >= rect.x
    );
}

// Exact pixel count of a zone list (runs never overlap within a
// component, and components are disjoint).
export function zonesPixelCount(zones) {
    let total = 0;
    for (const z of zones) {
        for (const r of z.runs) total += r.x1 - r.x0 + 1;
    }
    return total;
}

// Deep equality of two zone lists (order and runs, order-sensitive).
export function zonesEqual(a, b) {
    if (a.length !== b.length) return false;
    return a.every((z, i) => {
        const o = b[i];
        return z.order === o.order &&
            z.runs.length === o.runs.length &&
            z.runs.every((r, j) =>
                r.y === o.runs[j].y && r.x0 === o.runs[j].x0 && r.x1 === o.runs[j].x1
            );
    });
}

// Groups a cell set into 4-connected components (edge adjacency; a
// corner touch is NOT contiguous). Returns an array of cell sets.
function connectedComponents(cells) {
    const components = [];
    const seen = new Set();
    for (const key of cells) {
        if (seen.has(key)) continue;
        // BFS over the component containing this cell
        const comp = new Set([key]);
        seen.add(key);
        const queue = [key];
        while (queue.length > 0) {
            const [cx, cy] = queue.pop().split(',').map(Number);
            for (const [nx, ny] of [[cx + 1, cy], [cx - 1, cy], [cx, cy + 1], [cx, cy - 1]]) {
                const nkey = `${nx},${ny}`;
                if (cells.has(nkey) && !seen.has(nkey)) {
                    seen.add(nkey);
                    comp.add(nkey);
                    queue.push(nkey);
                }
            }
        }
        components.push(comp);
    }
    return components;
}

// Encodes one component (a cell set) as normalized runs.
function componentToRuns(comp) {
    const rows = new Map();
    for (const key of comp) {
        const [col, row] = key.split(',').map(Number);
        if (!rows.has(row)) rows.set(row, []);
        rows.get(row).push(col);
    }
    const runs = [];
    for (const row of [...rows.keys()].sort((a, b) => a - b)) {
        const cols = rows.get(row).sort((a, b) => a - b);
        let start = cols[0];
        let prev = cols[0];
        for (let i = 1; i <= cols.length; i++) {
            if (cols[i] !== prev + 1) {
                runs.push({ y: row, x0: start, x1: prev });
                start = cols[i];
            }
            prev = cols[i];
        }
    }
    return runs;
}

// Rebuilds a zone list from a cell set, preserving the creation orders:
// each new component inherits the smallest order among the old zones
// it shares cells with (fusions keep the eldest order, fragments of a
// split zone keep their parent's), and genuinely new components take
// fresh orders. The result is sorted canonically (order, top-left).
export function rebuildZones(oldZones, cells) {
    if (cells.size === 0) return [];
    const oldCellsPerZone = oldZones.map(z => ({ order: z.order, cells: zoneCellSet([z]) }));
    const zones = [];
    for (const comp of connectedComponents(cells)) {
        let order = null;
        for (const old of oldCellsPerZone) {
            if (order !== null && old.order >= order) continue;
            for (const key of comp) {
                if (old.cells.has(key)) {
                    order = old.order;
                    break;
                }
            }
        }
        if (order === null) order = nextZoneOrder();
        zones.push({ order, runs: componentToRuns(comp) });
    }
    zones.sort((a, b) => {
        const ta = a.runs[0], tb = b.runs[0];
        return a.order - b.order || ta.y - tb.y || ta.x0 - tb.x0;
    });
    return zones;
}

// Merges `addedZones` into `baseZones`: the union of their cells is rebuilt
// into connected components. Both sides count as "old" zones, so a component
// keeps the eldest creation order it touches (a fused base+added component
// keeps the earlier of the two) and a disjoint added zone keeps its own
// order. Backs the "Copy zones → Merge" action.
export function mergeZones(baseZones, addedZones) {
    const cells = cellSetFromZones(baseZones);
    for (const key of cellSetFromZones(addedZones)) cells.add(key);
    return rebuildZones([...baseZones, ...addedZones], cells);
}

// Rebuilds a zone list from a grid mask: the run-based counterpart of
// `rebuildZones`, used by the selection tools. It never materializes a
// "col,row" key (a full-grid selection used to allocate millions of
// strings), only row intervals and typed arrays.
//
// The semantics are exactly `rebuildZones`'s:
// - components are 4-connected (edge adjacency, a corner touch is not
//   contiguous);
// - a component inherits the smallest order among the old zones it touches
//   (a fusion keeps the eldest, fragments of a split zone keep the parent's);
// - a genuinely new component takes a fresh order, consumed in the order its
//   cells were *discovered* by the gesture — `regionRank` carries that
//   insertion order (row-major for a rectangle, interior then boundary for a
//   lasso, DFS for the adjacent wand), so the zone-by-zone reading order is
//   unchanged;
// - the result is sorted canonically (order, top-left).
export function zonesFromMask(oldZones, mask, width, height, regionRank = null) {
    // Result intervals: the mask's maximal runs, row by row.
    const intervals = [];
    const byRow = new Array(height);
    for (let row = 0; row < height; row++) {
        const base = row * width;
        let col = 0;
        while (col < width) {
            while (col < width && !mask[base + col]) col++;
            if (col >= width) break;
            const x0 = col;
            while (col < width && mask[base + col]) col++;
            const interval = { y: row, x0, x1: col - 1, order: null, rank: null, index: intervals.length };
            intervals.push(interval);
            (byRow[row] ??= []).push(interval);
        }
    }
    if (intervals.length === 0) return [];

    // Old zones: tag the result intervals they still cover with their order.
    for (const zone of oldZones) {
        const order = Number.isFinite(zone?.order) ? zone.order : 0;
        for (const run of zone.runs) {
            const rowIntervals = byRow[run.y];
            if (!rowIntervals) continue;
            const x0 = Math.max(0, Math.min(run.x0, run.x1));
            const x1 = Math.min(width - 1, Math.max(run.x0, run.x1));
            if (x1 < x0) continue;
            for (const interval of rowIntervals) {
                if (interval.x1 < x0 || interval.x0 > x1) continue;
                if (interval.order === null || order < interval.order) interval.order = order;
            }
        }
    }

    // New cells: the smallest insertion index per interval decides the
    // discovery order of the components it takes part in.
    if (regionRank) {
        for (const interval of intervals) {
            const base = interval.y * width;
            for (let col = interval.x0; col <= interval.x1; col++) {
                const rank = regionRank[base + col];
                if (rank >= 0 && (interval.rank === null || rank < interval.rank)) interval.rank = rank;
            }
        }
    }

    // 4-connected components: intervals of consecutive rows that share a
    // column are the same component.
    const parent = new Int32Array(intervals.length);
    for (let i = 0; i < intervals.length; i++) parent[i] = i;
    const find = (i) => {
        let root = i;
        while (parent[root] !== root) root = parent[root];
        while (parent[i] !== root) {
            const next = parent[i];
            parent[i] = root;
            i = next;
        }
        return root;
    };
    const union = (a, b) => {
        const ra = find(a), rb = find(b);
        if (ra !== rb) parent[rb] = ra;
    };
    for (let row = 1; row < height; row++) {
        const above = byRow[row - 1];
        const current = byRow[row];
        if (!above || !current) continue;
        let i = 0, j = 0;
        while (i < above.length && j < current.length) {
            const a = above[i], b = current[j];
            if (a.x1 < b.x0) i++;
            else if (b.x1 < a.x0) j++;
            else {
                union(a.index, b.index);
                if (a.x1 < b.x1) i++;
                else j++;
            }
        }
    }

    // Aggregate: one component per root, with its inherited order, its
    // discovery rank and its runs.
    const components = new Map();
    for (const interval of intervals) {
        const root = find(interval.index);
        let component = components.get(root);
        if (!component) {
            component = { order: null, rank: null, runs: [] };
            components.set(root, component);
        }
        if (interval.order !== null && (component.order === null || interval.order < component.order)) {
            component.order = interval.order;
        }
        if (interval.rank !== null && (component.rank === null || interval.rank < component.rank)) {
            component.rank = interval.rank;
        }
        component.runs.push({ y: interval.y, x0: interval.x0, x1: interval.x1 });
    }

    // Fresh orders, consumed in discovery order (the zone-by-zone reading
    // order of the new components follows the gesture exactly).
    const fresh = [...components.values()].filter(component => component.order === null);
    fresh.sort((a, b) => (a.rank ?? Number.MAX_SAFE_INTEGER) - (b.rank ?? Number.MAX_SAFE_INTEGER));
    for (const component of fresh) component.order = nextZoneOrder();

    const zones = [];
    for (const component of components.values()) {
        component.runs.sort((a, b) => a.y - b.y || a.x0 - b.x0);
        zones.push({ order: component.order, runs: component.runs });
    }
    zones.sort((a, b) => {
        const ta = a.runs[0], tb = b.runs[0];
        return a.order - b.order || ta.y - tb.y || ta.x0 - tb.x0;
    });
    return zones;
}

// Shared zone rendering for the main viewer and the projection mirror
// window. Pure drawing helpers only: no app state, no event handling —
// both windows own their own state and canvases, and feed them to these
// functions.

// Mute rest glyph, drawn on every manually silenced pixel of a zone.
// Rendered with the Noto Music font (self-hosted, loaded on demand via
// unicode-range).
export const MUTE_GLYPH = '𝆝';

// Computes the render rect of the image inside a viewer of the given
// dimensions (object-fit: contain), in grid cell units.
export function computeLayout(viewW, viewH, gridW, gridH) {
    if (!gridW || !gridH || !viewW || !viewH) return null;
    const imgRatio  = gridW / gridH;
    const viewRatio = viewW / viewH;
    let renderW, renderH;
    if (imgRatio > viewRatio) { renderW = viewW; renderH = viewW / imgRatio; }
    else                      { renderH = viewH; renderW = viewH * imgRatio; }
    return {
        renderW, renderH,
        offsetX: (viewW - renderW) / 2,
        offsetY: (viewH - renderH) / 2,
        cellW: renderW / gridW,
        cellH: renderH / gridH,
        gridW, gridH,
    };
}

// ---------- Zoomed viewer layout ----------
// The viewer can be magnified for precise zone selection on busy images.
// computeLayout stays the plain contain-fit; the helpers below wrap it.
// Both the interactive main viewer and the projection mirror (which
// mirrors the main viewer's zoom/pan) render through these helpers. All
// pure, unit-tested.

const MIN_ZOOM = 1;
const MAX_ZOOM = 40;

// Clamps a magnification factor into the supported range.
export function clampZoom(zoom) {
    if (!Number.isFinite(zoom)) return MIN_ZOOM;
    return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom));
}

// Keeps the view inside the image: on an axis where the rendered image is
// larger than the viewer, the center fraction is constrained so no empty
// gap shows past an edge; otherwise the axis is centered.
export function clampZoomCenter(centerX, centerY, viewW, viewH, renderW, renderH) {
    const clampAxis = (c, view, render) => {
        if (render <= view) return 0.5;
        const m = view / (2 * render);
        return Math.min(1 - m, Math.max(m, c));
    };
    return {
        x: clampAxis(centerX, viewW, renderW),
        y: clampAxis(centerY, viewH, renderH),
    };
}

// Contain-fit layout magnified by `zoom`, positioned so the image
// fraction (centerX, centerY) sits at the viewer center. At zoom <= 1 it
// is exactly computeLayout.
export function computeZoomedLayout(viewW, viewH, gridW, gridH, zoom = 1, centerX = 0.5, centerY = 0.5) {
    const base = computeLayout(viewW, viewH, gridW, gridH);
    if (!base) return null;
    const z = clampZoom(zoom);
    if (z <= 1) return base;
    const renderW = base.renderW * z;
    const renderH = base.renderH * z;
    const c = clampZoomCenter(centerX, centerY, viewW, viewH, renderW, renderH);
    return {
        renderW, renderH,
        offsetX: viewW / 2 - c.x * renderW,
        offsetY: viewH / 2 - c.y * renderH,
        cellW: renderW / gridW,
        cellH: renderH / gridH,
        gridW, gridH,
    };
}

// New zoom + center that keeps the image point under (viewX, viewY)
// (viewer-relative pixels) fixed while magnifying. `base` is the fit
// layout, `current` the current zoomed layout.
export function zoomAtPoint(base, current, viewX, viewY, newZoom, viewW, viewH) {
    const z = clampZoom(newZoom);
    if (z <= 1) return { zoom: 1, centerX: 0.5, centerY: 0.5 };
    const fx = (viewX - current.offsetX) / current.renderW;
    const fy = (viewY - current.offsetY) / current.renderH;
    const renderW = base.renderW * z;
    const renderH = base.renderH * z;
    const c = clampZoomCenter(
        fx + (viewW / 2 - viewX) / renderW,
        fy + (viewH / 2 - viewY) / renderH,
        viewW, viewH, renderW, renderH,
    );
    return { zoom: z, centerX: c.x, centerY: c.y };
}

// Builds the set of selected cells from zones (connected components
// stored as runs): "col,row" keys, one per covered cell. Kept for the small
// paths (copy/merge, tests); the selection tools work on masks instead
// (see synth/cell-mask.js), never on one key per cell.
export function cellSetFromZones(zones) {
    const cells = new Set();
    for (const z of zones) {
        for (const r of z.runs) {
            for (let col = r.x0; col <= r.x1; col++) {
                cells.add(`${col},${r.y}`);
            }
        }
    }
    return cells;
}

// Union of a zone list as merged row intervals: rows[y] = [{ x0, x1 }].
// Runs of different components that touch in a row are fused, so the
// resulting contour never shows a seam inside the selection. This is the
// string-free replacement of `cellSetFromZones` for drawing.
export function zoneIntervals(zones, width, height) {
    const rows = new Array(height);
    for (const zone of zones) {
        for (const run of zone.runs) {
            if (run.y < 0 || run.y >= height) continue;
            const x0 = Math.max(0, Math.min(run.x0, run.x1));
            const x1 = Math.min(width - 1, Math.max(run.x0, run.x1));
            if (x1 < x0) continue;
            (rows[run.y] ??= []).push({ x0, x1 });
        }
    }
    for (let y = 0; y < height; y++) {
        const list = rows[y];
        if (!list || list.length < 2) continue;
        list.sort((a, b) => a.x0 - b.x0);
        const merged = [list[0]];
        for (let i = 1; i < list.length; i++) {
            const last = merged[merged.length - 1];
            if (list[i].x0 <= last.x1 + 1) last.x1 = Math.max(last.x1, list[i].x1);
            else merged.push(list[i]);
        }
        rows[y] = merged;
    }
    return rows;
}

// Intersection of two run lists (both in RLE form), as runs. Used to clip the
// silences to the selection without enumerating cells.
export function intersectZoneRuns(a, b, width, height) {
    const left = zoneIntervals(a, width, height);
    const right = zoneIntervals(b, width, height);
    const out = [];
    for (let y = 0; y < height; y++) {
        const la = left[y], lb = right[y];
        if (!la || !lb) continue;
        let i = 0, j = 0;
        while (i < la.length && j < lb.length) {
            const x0 = Math.max(la[i].x0, lb[j].x0);
            const x1 = Math.min(la[i].x1, lb[j].x1);
            if (x0 <= x1) out.push({ y, x0, x1 });
            if (la[i].x1 < lb[j].x1) i++;
            else j++;
        }
    }
    return out;
}

// Draws one row interval as a rectangle inside the viewer.
export function fillIntervals(ctx, rows, offsetX, offsetY, cellW, cellH) {
    for (let y = 0; y < rows.length; y++) {
        const list = rows[y];
        if (!list) continue;
        const top = offsetY + y * cellH;
        for (const iv of list) {
            ctx.fillRect(offsetX + iv.x0 * cellW, top, (iv.x1 - iv.x0 + 1) * cellW, cellH);
        }
    }
}

// Traces the union outline of row intervals: every cell edge that does not
// touch another covered cell, with the horizontal edges merged into spans.
// Geometrically identical to the historical per-cell trace (one closed
// contour per component, the irregular shape of a lasso included) for a
// fraction of the path operations.
export function strokeIntervals(ctx, rows, offsetX, offsetY, cellW, cellH) {
    ctx.beginPath();
    for (let y = 0; y < rows.length; y++) {
        const list = rows[y];
        if (!list) continue;
        const above = y > 0 ? rows[y - 1] : null;
        const below = y + 1 < rows.length ? rows[y + 1] : null;
        const top = offsetY + y * cellH;
        const bottom = top + cellH;
        for (const iv of list) {
            emitHorizontalGaps(ctx, above, iv, top, offsetX, cellW);
            emitHorizontalGaps(ctx, below, iv, bottom, offsetX, cellW);
            const left = offsetX + iv.x0 * cellW;
            const right = offsetX + (iv.x1 + 1) * cellW;
            ctx.moveTo(left, top);
            ctx.lineTo(left, bottom);
            ctx.moveTo(right, top);
            ctx.lineTo(right, bottom);
        }
    }
    ctx.stroke();
}

// Emits the parts of one interval's top (or bottom) edge that the row on the
// other side does not cover.
function emitHorizontalGaps(ctx, neighbour, interval, y, offsetX, cellW) {
    const edge = (x0, x1) => {
        ctx.moveTo(offsetX + x0 * cellW, y);
        ctx.lineTo(offsetX + (x1 + 1) * cellW, y);
    };
    if (!neighbour || neighbour.length === 0) {
        edge(interval.x0, interval.x1);
        return;
    }
    let x = interval.x0;
    for (const other of neighbour) {
        if (other.x1 < x) continue;
        if (other.x0 > interval.x1) break;
        if (other.x0 > x) edge(x, other.x0 - 1);
        x = Math.max(x, other.x1 + 1);
        if (x > interval.x1) break;
    }
    if (x <= interval.x1) edge(x, interval.x1);
}

// Per-row intervals of a run list already in RLE form ({ y, x0, x1 }).
function runsToIntervals(runs, height) {
    const rows = new Array(height);
    for (const run of runs) (rows[run.y] ??= []).push({ x0: run.x0, x1: run.x1 });
    return rows;
}

// Draws one synth's zones onto a canvas: light fill of every zone run (the
// image stays readable underneath), single outline of the union's contours,
// then the mute marks — a semi-transparent black veil (readable at any cell
// size) topped with the rest glyph in the synth's color when cells are large
// enough for it to read (below ~9px it would turn into a colored blur).
// `muteZones` is the synth's silence RLE, clipped to `zones` here (silences
// always live inside the selection).
export function drawZones(ctx, layout, { color, zones, muteZones }) {
    const { offsetX, offsetY, cellW, cellH, gridW, gridH } = layout;
    const rows = zoneIntervals(zones, gridW, gridH);

    ctx.save();

    // Light fill of the selection union: the image stays readable underneath.
    ctx.globalAlpha = 0.3;
    ctx.fillStyle = color;
    fillIntervals(ctx, rows, offsetX, offsetY, cellW, cellH);

    // Single outline of the union: one closed contour per component, the
    // actual shape (lasso included) instead of the seams of the rectangles.
    ctx.globalAlpha = 1;
    ctx.strokeStyle = color;
    ctx.lineWidth = 1.5;
    strokeIntervals(ctx, rows, offsetX, offsetY, cellW, cellH);

    const muted = muteZones && muteZones.length
        ? runsToIntervals(intersectZoneRuns(muteZones, zones, gridW, gridH), gridH)
        : null;
    if (muted) {
        const canDrawGlyphs = cellH >= 9 && cellW >= 9;
        const fontSize = Math.min(cellW, cellH) * 0.9;
        let muteCount = 0;
        for (let y = 0; y < muted.length; y++) {
            for (const iv of muted[y] || []) muteCount += iv.x1 - iv.x0 + 1;
        }
        // Rest glyphs are text: on a huge silence set at a large zoom the
        // per-cell pass would cost more than the whole paint. Keep the veil
        // exact and thin the glyphs out (a regular, readable sub-grid).
        const glyphStep = canDrawGlyphs ? Math.max(1, Math.ceil(muteCount / 4096)) : 1;

        for (let y = 0; y < muted.length; y++) {
            const list = muted[y];
            if (!list) continue;
            const top = offsetY + y * cellH;
            for (const iv of list) {
                ctx.globalAlpha = 0.55;
                ctx.fillStyle = 'black';
                ctx.fillRect(offsetX + iv.x0 * cellW, top, (iv.x1 - iv.x0 + 1) * cellW, cellH);
            }
        }
        if (canDrawGlyphs) {
            ctx.globalAlpha = 0.9;
            ctx.fillStyle = color;
            ctx.textAlign = 'center';
            ctx.textBaseline = 'middle';
            ctx.font = `${fontSize}px "Noto Music"`;
            for (let y = 0; y < muted.length; y++) {
                const list = muted[y];
                if (!list) continue;
                const top = offsetY + y * cellH;
                for (const iv of list) {
                    for (let col = iv.x0; col <= iv.x1; col += glyphStep) {
                        ctx.fillText(MUTE_GLYPH, offsetX + (col + 0.5) * cellW, top + cellH / 2);
                    }
                }
            }
        }
    }

    ctx.restore();
}

// Draws one playhead cell: semi-transparent fill of the whole cell in
// the synth's color, like the main viewer's cursor layer. A muted cell
// (manual silence) keeps its cursor, drawn at half opacity so it stays
// visible above the silence veil.
export function drawCursorCell(ctx, layout, { color, cursor, muted }) {
    const { offsetX, offsetY, cellW, cellH, gridW } = layout;
    const col = cursor % gridW;
    const row = Math.floor(cursor / gridW);
    ctx.save();
    ctx.globalAlpha = muted ? 0.375 : 0.75;
    ctx.fillStyle = color;
    ctx.fillRect(offsetX + col * cellW, offsetY + row * cellH, cellW, cellH);
    ctx.restore();
}
