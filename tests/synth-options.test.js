// Unit tests for the configurable synth options (src/js/synth/model.js).
// The DOM-writing helpers (applyScaleSelection, refreshScaleSelects) are
// out of scope; the stores, the option markup and the note math are tested.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    DEFAULT_SCALES, CHROMATIC_NOTES, getSynthColors, setSynthColors,
    getNoteRangeBounds, setNoteRangeBounds,
    setScales, getScales, scaleOptionsHtml,
    mergedNoteRanges, countScaleNotes,
    pixelHue, rescaleIntoRange, allowedPitches, snapToAllowed, effectiveNoteForPixel,
    hueSectors, sectorNoteForHue, linearRangeSegments, linearOctaveMarks,
} from '../src/js/synth/model.js';

const MAJOR = [0, 2, 4, 5, 7, 9, 11];
const MAJOR_PENTATONIC = [0, 2, 4, 7, 9];

test('the default palette has twelve colors', () => {
    assert.equal(getSynthColors().length, 12);
});

test('setSynthColors replaces the palette', () => {
    const original = getSynthColors();
    setSynthColors(['#123456']);
    assert.deepEqual(getSynthColors(), ['#123456']);
    setSynthColors(original); // restore for the other tests
});

test('the default note-range bounds are the three filters', () => {
    assert.deepEqual(getNoteRangeBounds(), [[21, 47], [48, 71], [72, 108]]);
});

test('setNoteRangeBounds replaces the bounds', () => {
    const original = getNoteRangeBounds();
    setNoteRangeBounds([[0, 10], [11, 20], [21, 127]]);
    assert.deepEqual(getNoteRangeBounds(), [[0, 10], [11, 20], [21, 127]]);
    setNoteRangeBounds(original);
});

test('the default scales mirror the backend built-ins', () => {
    setScales(DEFAULT_SCALES); // other tests may have replaced the store
    assert.equal(DEFAULT_SCALES.length, 14);
    assert.equal(DEFAULT_SCALES[0].name, 'Chromatic');
    assert.deepEqual(DEFAULT_SCALES[0].notes, CHROMATIC_NOTES);
    assert.deepEqual(DEFAULT_SCALES[1].notes, MAJOR);
    assert.equal(getScales().length, 14);
});

test('setScales normalizes names, notes and duplicates', () => {
    setScales([
        { name: '  Major  ', notes: [11, 7, 4, 2, 0, 4, 12], enabled: true },
        { name: 'Major', notes: [0, 1], enabled: false }, // duplicate name
        { name: '   ', notes: [0], enabled: true },       // empty name
        { name: 'Broken', notes: [12, 42], enabled: true }, // no valid note
        { name: 'Custom', notes: [0, 3, 7], enabled: false },
    ]);
    assert.deepEqual(getScales(), [
        { name: 'Major', notes: [0, 2, 4, 7, 11], enabled: true },
        { name: 'Custom', notes: [0, 3, 7], enabled: false },
    ]);
    setScales(DEFAULT_SCALES);
});

test('setScales defaults an omitted enabled flag to true', () => {
    setScales([{ name: 'Only named', notes: [0, 4, 7] }]);
    assert.deepEqual(getScales(), [
        { name: 'Only named', notes: [0, 4, 7], enabled: true },
    ]);
    setScales(DEFAULT_SCALES);
});

test('scaleOptionsHtml only lists the enabled scales, in store order', () => {
    setScales([
        { name: 'Major', notes: MAJOR, enabled: true },
        { name: 'Dorian', notes: [0, 2, 3, 5, 7, 9, 10], enabled: false },
        { name: 'Custom', notes: [0, 3, 7], enabled: true },
    ]);
    const html = scaleOptionsHtml(null);
    assert.match(html, /data-name="Major"/);
    assert.match(html, /data-name="Custom"/);
    assert.doesNotMatch(html, /data-name="Dorian"/);
    assert.ok(html.indexOf('Major') < html.indexOf('Custom'));
});

test('scaleOptionsHtml adds a ghost option for a disabled or removed scale', () => {
    setScales([
        { name: 'Major', notes: MAJOR, enabled: true },
        { name: 'Dorian', notes: [0, 2, 3, 5, 7, 9, 10], enabled: false },
    ]);
    assert.match(
        scaleOptionsHtml({ name: 'Dorian', notes: [0, 2, 3, 5, 7, 9, 10] }),
        /data-name="Dorian"/,
    );
    assert.match(
        scaleOptionsHtml({ name: 'Removed', notes: [0, 1, 6] }),
        /data-name="Removed"/,
    );
    // A same-named config entry with different notes gets a ghost sibling
    const html = scaleOptionsHtml({ name: 'Major', notes: [0, 1, 2] });
    assert.equal((html.match(/data-name="Major"/g) || []).length, 2);
    setScales(DEFAULT_SCALES);
});

test('scaleOptionsHtml escapes hand-edited scale names', () => {
    setScales([{ name: 'A "quoted" <scale>', notes: [0], enabled: true }]);
    const html = scaleOptionsHtml(null);
    assert.match(html, /data-name="A &quot;quoted&quot; &lt;scale&gt;"/);
    assert.doesNotMatch(html, /<scale>/);
    setScales(DEFAULT_SCALES);
});

test('mergedNoteRanges returns nothing when no filter is enabled', () => {
    assert.deepEqual(mergedNoteRanges([[21, 47], [48, 71], [72, 108]], [false, false, false]), []);
});

test('mergedNoteRanges keeps a single enabled filter', () => {
    assert.deepEqual(mergedNoteRanges([[21, 47], [48, 71], [72, 108]], [true, false, false]), [[21, 47]]);
});

test('mergedNoteRanges fuses adjacent filters', () => {
    assert.deepEqual(mergedNoteRanges([[21, 47], [48, 71], [72, 108]], [true, true, false]), [[21, 71]]);
});

test('mergedNoteRanges keeps disjoint filters apart, in ascending order', () => {
    assert.deepEqual(
        mergedNoteRanges([[21, 47], [48, 71], [72, 108]], [true, false, true]),
        [[21, 47], [72, 108]],
    );
});

test('mergedNoteRanges merges every filter into one range', () => {
    assert.deepEqual(mergedNoteRanges([[21, 47], [48, 71], [72, 108]], [true, true, true]), [[21, 108]]);
});

test('mergedNoteRanges never mutates the bounds it is given', () => {
    const bounds = [[21, 47], [48, 71], [72, 108]];
    mergedNoteRanges(bounds, [true, true, true]);
    assert.deepEqual(bounds, [[21, 47], [48, 71], [72, 108]]);
});

test('countScaleNotes counts every pitch on the chromatic scale', () => {
    assert.equal(countScaleNotes([[60, 71]], CHROMATIC_NOTES, 0), 12);
    assert.equal(countScaleNotes([[21, 47]], CHROMATIC_NOTES, 0), 27);
});

test('countScaleNotes follows the chosen scale', () => {
    assert.equal(countScaleNotes([[60, 71]], MAJOR, 0), 7);
    assert.equal(countScaleNotes([[60, 71]], MAJOR_PENTATONIC, 0), 5);
});

test('countScaleNotes sums across disjoint ranges', () => {
    assert.equal(
        countScaleNotes([[60, 71], [72, 83]], MAJOR, 0),
        countScaleNotes([[60, 83]], MAJOR, 0),
    );
});

test('countScaleNotes follows the tonic', () => {
    assert.equal(countScaleNotes([[60, 60]], MAJOR, 0), 1); // C in C major
    assert.equal(countScaleNotes([[61, 61]], MAJOR, 0), 0); // C# not in C major
    assert.equal(countScaleNotes([[61, 61]], MAJOR, 1), 1); // C# is the tonic of C# major
});

const BOUNDS = [[21, 47], [48, 71], [72, 108]];

test('pixelHue returns the HSL hue of primary colors', () => {
    assert.equal(pixelHue(255, 0, 0), 0);     // red
    assert.equal(pixelHue(0, 255, 0), 120);   // green
    assert.equal(pixelHue(0, 0, 255), 240);   // blue
});

test('pixelHue returns 0 for achromatic pixels', () => {
    assert.equal(pixelHue(128, 128, 128), 0);
    assert.equal(pixelHue(0, 0, 0), 0);
});

test('rescaleIntoRange uses the full 0-127 range when nothing is enabled', () => {
    assert.equal(rescaleIntoRange(0, BOUNDS, [false, false, false]), 0);
    assert.equal(rescaleIntoRange(0.5, BOUNDS, [false, false, false]), 64);
    assert.equal(rescaleIntoRange(1, BOUNDS, [false, false, false]), 127);
});

test('rescaleIntoRange sweeps across a single enabled range', () => {
    assert.equal(rescaleIntoRange(0, BOUNDS, [true, false, false]), 21);
    assert.equal(rescaleIntoRange(0.5, BOUNDS, [true, false, false]), 34);
    assert.equal(rescaleIntoRange(1, BOUNDS, [true, false, false]), 47);
});

test('rescaleIntoRange skips the gaps between disjoint ranges', () => {
    // bass + treble: 27 + 37 = 64 notes, the medium gap is skipped
    assert.equal(rescaleIntoRange(0, BOUNDS, [true, false, true]), 21);
    assert.equal(rescaleIntoRange(0.5, BOUNDS, [true, false, true]), 77);
    assert.equal(rescaleIntoRange(1, BOUNDS, [true, false, true]), 108);
});

test('allowedPitches keeps only the scale degrees within the ranges', () => {
    const allowed = allowedPitches(MAJOR, 0, BOUNDS, [true, false, false]);
    assert.equal(allowed[0], 21);          // A (21) is the 6th degree of C major
    assert.equal(allowed[allowed.length - 1], 47);
    assert.equal(allowed.length, 16);
});

test('snapToAllowed rounds to the nearest allowed pitch, ties to the lower', () => {
    assert.deepEqual(snapToAllowed(60, [60, 62, 64]), 60);
    assert.equal(snapToAllowed(61, [60, 62, 64]), 60); // tie -> lower
    assert.equal(snapToAllowed(63, [60, 62, 64]), 62); // tie -> lower
    assert.equal(snapToAllowed(65, [60, 62, 64]), 64); // above the top
    assert.equal(snapToAllowed(59, [60, 62, 64]), 60); // below the bottom
});

test('snapToAllowed returns the note unchanged when nothing is allowed', () => {
    assert.equal(snapToAllowed(61, []), 61);
});

test('effectiveNoteForPixel rescales then snaps for a scale', () => {
    // chromatic: pure rescale
    assert.equal(effectiveNoteForPixel(0, CHROMATIC_NOTES, 0, BOUNDS, [true, false, false]), 21);
    assert.equal(effectiveNoteForPixel(1, CHROMATIC_NOTES, 0, BOUNDS, [true, false, false]), 47);
    // major from C: 21 (A) is a degree, kept as-is; 47 (B) is one too
    assert.equal(effectiveNoteForPixel(0, MAJOR, 0, BOUNDS, [true, false, false]), 21);
    assert.equal(effectiveNoteForPixel(1, MAJOR, 0, BOUNDS, [true, false, false]), 47);
    // major from C#, 21 (A) is not a degree: snaps up to the nearest (22, A#)
    assert.equal(effectiveNoteForPixel(0, MAJOR, 1, BOUNDS, [true, false, false]), 22);
});

const ALL = [false, false, false];

test('hueSectors starts on the tonic and follows the scale', () => {
    const sectors = hueSectors(MAJOR, 0);
    assert.equal(sectors.length, 7);
    assert.deepEqual(sectors.map(s => s.pitchClass), [0, 2, 4, 5, 7, 9, 11]);
    assert.equal(sectors[0].start, 0);
    assert.equal(sectors[0].end, 360 / 7);
    assert.equal(sectors[6].end, 360);

    // Every sector's centre plays its own degree.
    for (const sector of sectors) {
        const hue = (sector.start + sector.end) / 2;
        assert.equal(
            sectorNoteForHue(hue, MAJOR, 0, BOUNDS, ALL) % 12,
            sector.pitchClass,
        );
    }

    // Tonic other than C: sector 0 is that pitch class.
    assert.deepEqual(
        hueSectors(MAJOR, 9).map(s => s.pitchClass),
        [9, 11, 1, 2, 4, 6, 8],
    );
});

test('hueSectors gives one equal sector per chromatic semitone', () => {
    const sectors = hueSectors(CHROMATIC_NOTES, 0);
    assert.equal(sectors.length, 12);
    assert.deepEqual(sectors.map(s => s.pitchClass), CHROMATIC_NOTES);
    assert.equal(sectors[0].start, 0);
    assert.equal(sectors[0].end, 30);
    assert.equal(sectors[11].start, 330);
    assert.equal(sectors[11].end, 360);
});

test('linearRangeSegments covers the whole track with the selected ranges', () => {
    // No filter: the linear mapping walks the full 0–127 range.
    assert.deepEqual(linearRangeSegments(BOUNDS, ALL), [
        { lo: 0, hi: 127, start: 0, end: 1 },
    ]);
    // A single filter fills the whole track.
    assert.deepEqual(linearRangeSegments(BOUNDS, [true, false, false]), [
        { lo: 21, hi: 47, start: 0, end: 1 },
    ]);
    // Adjacent filters are merged into one segment.
    assert.deepEqual(linearRangeSegments(BOUNDS, [true, true, false]), [
        { lo: 21, hi: 71, start: 0, end: 1 },
    ]);
});

test('linearRangeSegments shares the track by note count', () => {
    const segments = linearRangeSegments(BOUNDS, [true, false, true]);
    assert.equal(segments.length, 2);
    // Bass 21–47 = 27 notes, treble 72–108 = 37 notes (64 total).
    assert.deepEqual(segments[0], { lo: 21, hi: 47, start: 0, end: 27 / 64 });
    assert.deepEqual(segments[1], { lo: 72, hi: 108, start: 27 / 64, end: 1 });
    assert.equal(segments[1].start, segments[0].end);
});

test('linearRangeSegments follows custom bounds and narrow ranges', () => {
    const bounds = [[60, 60], [61, 64], [65, 67]];
    // The first two bounds are adjacent: one merged 60–64 segment.
    assert.deepEqual(linearRangeSegments(bounds, [true, true, false]), [
        { lo: 60, hi: 64, start: 0, end: 1 },
    ]);
    // Disjoint: 1 note + 3 notes → quarter/eighth shares.
    const segments = linearRangeSegments(bounds, [true, false, true]);
    assert.equal(segments.length, 2);
    assert.equal(segments[0].end, 1 / 4);
    assert.equal(segments[1].start, 1 / 4);
    assert.equal(segments[1].end, 1);
});

// Positions are compared with a tolerance: they come from a floating-point
// share of the track, not from an exact rational.
function assertMarks(marks, expected) {
    assert.equal(marks.length, expected.length,
        `expected ${expected.length} marks, got ${marks.length}`);
    marks.forEach((mark, i) => {
        assert.equal(mark.note, expected[i][0], `mark ${i}: note`);
        assert.ok(Math.abs(mark.position - expected[i][1]) < 1e-12,
            `mark ${i}: position ${mark.position}, expected ${expected[i][1]}`);
    });
}

test('linearOctaveMarks marks every C inside the selected ranges', () => {
    // Bass 21–47 = A0…B2: two octaves start inside, at C1 (24) and C2 (36).
    assertMarks(linearOctaveMarks(linearRangeSegments(BOUNDS, [true, false, false])), [
        [24, 3 / 27],
        [36, 15 / 27],
    ]);
    // The full 0–127 range: every C from C0 to C9, the edge C-1 aside.
    const full = linearOctaveMarks(linearRangeSegments(BOUNDS, ALL));
    assertMarks(full, Array.from({ length: 10 }, (_, i) => [(i + 1) * 12, ((i + 1) * 12) / 128]));
});

test('linearOctaveMarks skips a C sitting on a range edge', () => {
    // Medium 48–71 starts on C3: the edge label already names it, only C4
    // (60) gets a division.
    assertMarks(linearOctaveMarks([{ lo: 48, hi: 71, start: 0, end: 1 }]), [[60, 0.5]]);
    // A range holding no interior C at all (C4 sits on its low edge).
    assert.deepEqual(linearOctaveMarks([{ lo: 60, hi: 71, start: 0, end: 1 }]), []);
    // Too narrow for an octave to start inside.
    assert.deepEqual(linearOctaveMarks([{ lo: 60, hi: 64, start: 0, end: 1 }]), []);
});

test('linearOctaveMarks follows the segments, not the track', () => {
    // Bass (27 notes) then treble (37 notes): the treble divisions start
    // after the bass's share of the track.
    const segments = linearRangeSegments(BOUNDS, [true, false, true]);
    assertMarks(linearOctaveMarks(segments), [
        [24, 3 / 64],
        [36, 15 / 64],
        [84, (27 + 84 - 72) / 64],
        [96, (27 + 96 - 72) / 64],
    ]);
});

test('the chromatic C sector only plays C, octaves ascending', () => {
    for (let i = 0; i <= 299; i++) {
        const note = sectorNoteForHue(i / 10, CHROMATIC_NOTES, 0, BOUNDS, ALL);
        assert.equal(note % 12, 0, `hue ${i / 10} must stay on C`);
    }
    assert.equal(sectorNoteForHue(0, CHROMATIC_NOTES, 0, BOUNDS, ALL), 0);
    assert.equal(sectorNoteForHue(15, CHROMATIC_NOTES, 0, BOUNDS, ALL), 60);
    assert.equal(sectorNoteForHue(29.9, CHROMATIC_NOTES, 0, BOUNDS, ALL), 120);

    const notes = Array.from({ length: 300 }, (_, i) =>
        sectorNoteForHue(i / 10, CHROMATIC_NOTES, 0, BOUNDS, ALL));
    for (let i = 1; i < notes.length; i++) {
        assert.ok(notes[i] >= notes[i - 1], `octaves must ascend at index ${i}`);
    }
});

test('the descending sector mapping reverses the octaves', () => {
    assert.equal(sectorNoteForHue(0, CHROMATIC_NOTES, 0, BOUNDS, ALL, true), 120);
    assert.equal(sectorNoteForHue(15, CHROMATIC_NOTES, 0, BOUNDS, ALL, true), 60);
    assert.equal(sectorNoteForHue(29.9, CHROMATIC_NOTES, 0, BOUNDS, ALL, true), 0);
});

test('a single or absent occurrence is handled', () => {
    const bounds = [[24, 24], [0, 0], [0, 0]];
    const toggles = [true, false, false];
    // Only C2 is in range: K = 1, direction has no effect.
    assert.equal(sectorNoteForHue(0, CHROMATIC_NOTES, 0, bounds, toggles), 24);
    assert.equal(sectorNoteForHue(29.9, CHROMATIC_NOTES, 0, bounds, toggles), 24);
    assert.equal(sectorNoteForHue(0, CHROMATIC_NOTES, 0, bounds, toggles, true), 24);
    assert.equal(sectorNoteForHue(29.9, CHROMATIC_NOTES, 0, bounds, toggles, true), 24);

    // 45° is in the C# sector, absent from the range: linear fallback.
    assert.equal(
        sectorNoteForHue(45, CHROMATIC_NOTES, 0, bounds, toggles),
        effectiveNoteForPixel(45 / 360, CHROMATIC_NOTES, 0, bounds, toggles),
    );
});

test('hue 360 folds back to zero and the hue shift moves the sectors', () => {
    assert.equal(
        sectorNoteForHue(360, CHROMATIC_NOTES, 0, BOUNDS, ALL),
        sectorNoteForHue(0, CHROMATIC_NOTES, 0, BOUNDS, ALL),
    );
    // A red pixel shifted by 30° lands in the C# sector.
    assert.equal(sectorNoteForHue((0 + 30) % 360, CHROMATIC_NOTES, 0, BOUNDS, ALL) % 12, 1);
});

test('sector notes stay in the range and the scale', () => {
    for (let hue = 0; hue < 360; hue++) {
        const note = sectorNoteForHue(hue, MAJOR, 9, BOUNDS, [true, false, false]);
        assert.ok(note >= 21 && note <= 47, `out of range: ${note}`);
        const rel = (((note - 9) % 12) + 12) % 12;
        assert.ok(MAJOR.includes(rel), `not in A major: ${note}`);
    }
});
