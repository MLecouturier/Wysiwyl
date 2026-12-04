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
