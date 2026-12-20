// Typed-array cell masks: the selection tools' working representation.
//
// A zone list (RLE) stays the model that is saved, sent to the backend and
// read by the synth; the tools, however, work on the whole grid at once —
// a lasso preview, a magic-wand flood, a clip — and enumerating millions of
// "col,row" strings per frame was what froze the webview. A mask is one byte
// per cell, so those operations become linear passes over typed arrays.
//
// All functions here are pure (no DOM, no app state) and unit-tested. The
// `rank` arrays carry the *insertion order* of a region's cells: the zone
// model derives a new component's creation order — its place in the synth's
// zone-by-zone reading order — from the order its cells were discovered in,
// so the tools must keep reproducing the historical insertion order exactly
// (row-major for a rectangle, interior then boundary for a lasso, DFS for the
// adjacent wand). `-1` marks a cell that is not part of the region.

// ---------- Masks ----------

export function createMask(width, height) {
    return new Uint8Array(Math.max(0, width) * Math.max(0, height));
}

// One byte per region cell: -1 outside the region, otherwise the insertion
// index (0, 1, 2, … in discovery order).
export function createRank(width, height) {
    const rank = new Int32Array(Math.max(0, width) * Math.max(0, height));
    rank.fill(-1);
    return rank;
}

export function clearMask(mask) {
    mask.fill(0);
}

// Rasterizes RLE zones into `mask`, clipped to the grid: cells outside are
// dropped (a lasso drawn past the image edge must never produce an
// out-of-grid coordinate the backend refuses). Returns the number of cells
// actually set, so a caller can tell whether anything was clipped by
// comparing it with the zones' own pixel count.
export function rasterizeZones(zones, width, height, mask) {
    clearMask(mask);
    let count = 0;
    for (const zone of zones) {
        for (const run of zone.runs) {
            if (run.y < 0 || run.y >= height) continue;
            const x0 = Math.max(0, Math.min(run.x0, run.x1));
            const x1 = Math.min(width - 1, Math.max(run.x0, run.x1));
            if (x1 < x0) continue;
            const base = run.y * width;
            for (let col = x0; col <= x1; col++) mask[base + col] = 1;
            count += x1 - x0 + 1;
        }
    }
    return count;
}

export function maskFromZones(zones, width, height) {
    const mask = createMask(width, height);
    rasterizeZones(zones, width, height, mask);
    return mask;
}

export function maskAny(mask) {
    for (let i = 0; i < mask.length; i++) if (mask[i]) return true;
    return false;
}

export function countMask(mask) {
    let count = 0;
    for (let i = 0; i < mask.length; i++) if (mask[i]) count++;
    return count;
}

// Byte equality, used to skip a rebuild when a gesture changed nothing.
export function masksEqual(a, b) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
}

export function clearRank(rank) {
    rank.fill(-1);
}

// target |= source
export function maskUnion(target, source) {
    for (let i = 0; i < target.length; i++) if (source[i]) target[i] = 1;
    return target;
}

// target &= ~source
export function maskSubtract(target, source) {
    for (let i = 0; i < target.length; i++) if (source[i]) target[i] = 0;
    return target;
}

// target ^= source
export function maskToggle(target, source) {
    for (let i = 0; i < target.length; i++) if (source[i]) target[i] ^= 1;
    return target;
}

// target &= source
export function maskIntersect(target, source) {
    for (let i = 0; i < target.length; i++) if (!source[i]) target[i] = 0;
    return target;
}

export function maskCopy(target, source) {
    target.set(source);
    return target;
}

// ---------- Regions ----------

// Rectangle region, inserted row by row (the historical order of the rect
// tools). `mask`/`rank` optional when only the geometry is needed.
export function rectRegion(rect, width, height, mask = null, rank = null) {
    const x0 = Math.max(0, rect.x);
    const y0 = Math.max(0, rect.y);
    const x1 = Math.min(width - 1, rect.x + rect.w - 1);
    const y1 = Math.min(height - 1, rect.y + rect.h - 1);
    let inserted = 0;
    for (let row = y0; row <= y1; row++) {
        const base = row * width;
        for (let col = x0; col <= x1; col++) {
            const idx = base + col;
            if (mask) mask[idx] = 1;
            if (rank) rank[idx] = inserted;
            inserted++;
        }
    }
    return inserted;
}

// Lasso polygon: interior cells (cell centres inside the closed shape,
// even-odd rule) then the cells the traced boundary passes through. The
// closing segment runs from the last point back to the start cell's centre.
//
// The interior fill is a scanline pass: crossings are computed with the exact
// same predicate as the historical per-cell test
// (`(yi > py) !== (yj > py)` and `px < x`), then paired by sorted x. It
// yields the same cells for a fraction of the cost (rows × edges instead of
// cells × edges). The boundary keeps the historical Bresenham walk and its
// insertion order, so new components keep the same creation order.
export function lassoRegion({ points, start, width, height, mask, rank = null }) {
    // Closed polygon in continuous coordinates (cell units).
    const poly = points.slice();
    poly.push({ x: start.col + 0.5, y: start.row + 0.5 });
    if (points.length === 1) {
        // Degenerate (a click): a sliver with no interior, boundary only.
        poly.push({ x: points[0].x, y: points[0].y + 0.01 });
    }

    // Interior: one scanline per row, crossings sorted then paired.
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
    for (const p of poly) {
        if (p.x < minX) minX = p.x;
        if (p.x > maxX) maxX = p.x;
        if (p.y < minY) minY = p.y;
        if (p.y > maxY) maxY = p.y;
    }
    const rowStart = Math.max(0, Math.floor(minY));
    const rowEnd = Math.min(height - 1, Math.ceil(maxY));
    const crossings = [];
    // Insertion index of the interior cells, row by row (the boundary below
    // continues the same counter, exactly like the historical Set order).
    let inserted = 0;
    for (let row = rowStart; row <= rowEnd; row++) {
        const py = row + 0.5;
        crossings.length = 0;
        for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
            const xi = poly[i].x, yi = poly[i].y;
            const xj = poly[j].x, yj = poly[j].y;
            if ((yi > py) !== (yj > py)) {
                crossings.push(((xj - xi) * (py - yi)) / (yj - yi) + xi);
            }
        }
        if (crossings.length < 2) continue;
        crossings.sort((a, b) => a - b);
        const base = row * width;
        for (let k = 0; k + 1 < crossings.length; k += 2) {
            const c0 = crossings[k], c1 = crossings[k + 1];
            if (!Number.isFinite(c0) || !Number.isFinite(c1)) continue;
            // Cells whose centre px = col + 0.5 satisfies c0 <= px < c1.
            let col = Math.max(0, Math.floor(c0 - 0.5));
            const last = Math.min(width - 1, Math.ceil(c1));
            for (; col <= last; col++) {
                const px = col + 0.5;
                if (px < c0) continue;
                if (px >= c1) break;
                const idx = base + col;
                if (mask[idx]) continue;
                mask[idx] = 1;
                if (rank) rank[idx] = inserted;
                inserted++;
            }
        }
    }

    // Boundary: every cell the traced polyline crosses, in polyline order,
    // inserted after the interior (a cell already set keeps its position).
    for (let i = 1; i < poly.length; i++) {
        inserted = traceSegment(poly[i - 1].x, poly[i - 1].y, poly[i].x, poly[i].y,
            width, height, mask, rank, inserted);
    }
    return inserted;
}

// Bresenham over the cell grid, writing the visited cells into a mask (and
// their insertion index into `rank` when given). Cells outside the grid are
// dropped. Returns the next insertion index.
function traceSegment(x0, y0, x1, y1, width, height, mask, rank, next) {
    x0 = Math.floor(x0); y0 = Math.floor(y0);
    x1 = Math.floor(x1); y1 = Math.floor(y1);
    const dx = Math.abs(x1 - x0);
    const dy = Math.abs(y1 - y0);
    const sx = x0 < x1 ? 1 : -1;
    const sy = y0 < y1 ? 1 : -1;
    let err = dx - dy;
    for (;;) {
        if (x0 >= 0 && y0 >= 0 && x0 < width && y0 < height) {
            const idx = y0 * width + x0;
            if (!mask[idx]) {
                mask[idx] = 1;
                if (rank) rank[idx] = next++;
            }
        }
        if (x0 === x1 && y0 === y1) break;
        const e2 = 2 * err;
        if (e2 > -dy) { err -= dy; x0 += sx; }
        if (e2 < dx) { err += dx; y0 += sy; }
    }
    return next;
}

// Colour predicate shared by both magic-wand modes: the largest per-channel
// difference (Chebyshev) against the seed, compared to the tolerance.
function withinTolerance(rgba, index, seed, limit) {
    return Math.max(
        Math.abs(rgba[index] - seed[0]),
        Math.abs(rgba[index + 1] - seed[1]),
        Math.abs(rgba[index + 2] - seed[2]),
    ) <= limit;
}

function seedColor(rgba, cell, width) {
    const index = (cell.row * width + cell.col) * 4;
    return [rgba[index], rgba[index + 1], rgba[index + 2]];
}

// Adjacent magic wand: 4-connected flood fill from the seed. The discovery
// order is the historical depth-first one (a LIFO stack, neighbours in the
// order right, left, down, up), because it decides the creation order of the
// new zones.
export function floodRegion(startCell, tolerance, rgba, width, height, mask, rank = null) {
    const seed = seedColor(rgba, startCell, width);
    const total = width * height;
    const seedIdx = startCell.row * width + startCell.col;
    mask[seedIdx] = 1;
    let inserted = 0;
    if (rank) rank[seedIdx] = inserted;
    inserted++;

    // Growable stack of cell indices.
    let stack = new Int32Array(1024);
    let size = 0;
    const push = (idx) => {
        if (size === stack.length) {
            const grown = new Int32Array(stack.length * 2);
            grown.set(stack);
            stack = grown;
        }
        stack[size++] = idx;
    };
    push(seedIdx);

    while (size > 0) {
        const idx = stack[--size];
        const col = idx % width;
        const row = (idx - col) / width;
        // Right, left, down, up: pushed in this order, popped last-first.
        const neighbours = [
            col + 1 < width ? idx + 1 : -1,
            col > 0 ? idx - 1 : -1,
            row + 1 < height ? idx + width : -1,
            row > 0 ? idx - width : -1,
        ];
        for (const next of neighbours) {
            if (next < 0 || next >= total || mask[next]) continue;
            if (!withinTolerance(rgba, next * 4, seed, tolerance)) continue;
            mask[next] = 1;
            if (rank) rank[next] = inserted;
            inserted++;
            push(next);
        }
    }
    return inserted;
}

// Non-adjacent magic wand: every in-tolerance cell of the whole grid, in
// row-major order (the historical scan order).
export function globalRegion(startCell, tolerance, rgba, width, height, mask, rank = null) {
    const seed = seedColor(rgba, startCell, width);
    let inserted = 0;
    for (let row = 0; row < height; row++) {
        const base = row * width;
        for (let col = 0; col < width; col++) {
            const idx = base + col;
            if (!withinTolerance(rgba, idx * 4, seed, tolerance)) continue;
            mask[idx] = 1;
            if (rank) rank[idx] = inserted;
            inserted++;
        }
    }
    return inserted;
}

// ---------- Derived masks ----------

// The cells a lasso/wand gesture will actually change, given the current
// selection and silences, plus the subset that ends up muted (the veil of the
// silence preview). Writes into `affected` / `willMute` and returns them.
// Pure: the historical `lassoAffectedCells`, expressed on masks.
// - add: every region cell joins the selection;
// - remove: region cells that are currently selected leave it;
// - silence: region cells inside the selection toggle — the played ones end
//   muted;
// - unsilence: muted region cells play again (none ends muted).
export function affectedMasks(mode, region, selected, muted, affected, willMute, width, height) {
    clearMask(affected);
    clearMask(willMute);
    const total = width * height;
    let changed = 0;
    for (let i = 0; i < total; i++) {
        if (!region[i]) continue;
        if (mode === 'remove') {
            if (selected[i]) { affected[i] = 1; changed++; }
        } else if (mode === 'silence') {
            if (!selected[i]) continue;
            affected[i] = 1;
            changed++;
            if (!muted[i]) willMute[i] = 1;
        } else if (mode === 'unsilence') {
            if (muted[i]) { affected[i] = 1; changed++; }
        } else {
            affected[i] = 1;
            changed++;
        }
    }
    return { affected, willMute, changed };
}

// ---------- Runs ----------

// Maximal horizontal runs of a mask, row by row: [{ y, x0, x1 }].
export function maskRuns(mask, width, height, out = []) {
    out.length = 0;
    for (let row = 0; row < height; row++) {
        const base = row * width;
        let col = 0;
        while (col < width) {
            while (col < width && !mask[base + col]) col++;
            if (col >= width) break;
            const x0 = col;
            while (col < width && mask[base + col]) col++;
            out.push({ y: row, x0, x1: col - 1 });
        }
    }
    return out;
}

// Per-row merged intervals of a mask: rows[y] = [{ x0, x1 }] (or undefined).
export function maskIntervals(mask, width, height) {
    const rows = new Array(height);
    for (let row = 0; row < height; row++) {
        const base = row * width;
        let col = 0;
        let list = null;
        while (col < width) {
            while (col < width && !mask[base + col]) col++;
            if (col >= width) break;
            const x0 = col;
            while (col < width && mask[base + col]) col++;
            (list ??= []).push({ x0, x1: col - 1 });
        }
        if (list) rows[row] = list;
    }
    return rows;
}
