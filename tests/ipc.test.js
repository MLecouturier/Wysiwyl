// Unit tests for the raw IPC image decoder (src/js/core/utils.js).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { decodePixelResponse } from '../src/js/core/utils.js';

// 2x1 image, little-endian header + flat RGBA + optional snapshot payload
// (the ASCII data URL the backend encodes for the projection mirror).
function sampleBuffer(snapshot = '') {
    const ascii = new TextEncoder().encode(snapshot);
    const buf = new Uint8Array(12 + 2 * 4 + ascii.length);
    const dv = new DataView(buf.buffer);
    dv.setUint32(0, 2, true); // width
    dv.setUint32(4, 1, true); // height
    dv.setUint32(8, ascii.length, true); // snapshot length
    buf.set([10, 20, 30, 255, 40, 50, 60, 255], 12);
    buf.set(ascii, 12 + 2 * 4);
    return buf;
}

test('decodePixelResponse reads the header and the pixels', () => {
    const out = decodePixelResponse(sampleBuffer());
    assert.equal(out.width, 2);
    assert.equal(out.height, 1);
    assert.equal(out.rgba.length, 8);
    assert.deepEqual([...out.rgba], [10, 20, 30, 255, 40, 50, 60, 255]);
});

test('decodePixelResponse accepts a raw ArrayBuffer', () => {
    const out = decodePixelResponse(sampleBuffer().buffer);
    assert.equal(out.width, 2);
    assert.equal(out.rgba[4], 40);
});

test('decodePixelResponse honors the byte offset of a subarray', () => {
    const inner = sampleBuffer();
    const padded = new Uint8Array(inner.length + 4);
    padded.set(inner, 4);
    const view = padded.subarray(4); // non-zero byteOffset
    const out = decodePixelResponse(view);
    assert.equal(out.width, 2);
    assert.deepEqual([...out.rgba], [10, 20, 30, 255, 40, 50, 60, 255]);
});

test('decodePixelResponse returns the projection snapshot when present', () => {
    const src = 'data:image/png;base64,AAAA';
    const out = decodePixelResponse(sampleBuffer(src));
    assert.equal(out.snapshot, src);
    // The snapshot never leaks into the RGBA window
    assert.equal(out.rgba.length, 8);
    assert.deepEqual([...out.rgba], [10, 20, 30, 255, 40, 50, 60, 255]);
});

test('decodePixelResponse reports no snapshot for a plain response', () => {
    assert.equal(decodePixelResponse(sampleBuffer()).snapshot, null);
});
