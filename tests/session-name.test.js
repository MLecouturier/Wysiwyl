// Unit tests for the session file naming (src/js/session/session.js).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { sessionNameFromPath, imageNameFromFileName } from '../src/js/session/session.js';

test('sessionNameFromPath strips the .wysiwyl extension', () => {
    assert.equal(sessionNameFromPath('/Users/me/My Song.wysiwyl'), 'My Song');
});

test('sessionNameFromPath strips the legacy .soundmap extension', () => {
    assert.equal(sessionNameFromPath('/Users/me/Old.soundmap'), 'Old');
});

test('sessionNameFromPath handles Windows separators', () => {
    assert.equal(sessionNameFromPath('C:\\Music\\Set 01.wysiwyl'), 'Set 01');
});

test('sessionNameFromPath keeps a name without a known extension', () => {
    assert.equal(sessionNameFromPath('/tmp/plain'), 'plain');
});

test('sessionNameFromPath is case-insensitive on the extension', () => {
    assert.equal(sessionNameFromPath('/tmp/Show.WYSIWYL'), 'Show');
});

test('sessionNameFromPath falls back to the base when the extension is the whole name', () => {
    // ".wysiwyl" alone: stripping would leave an empty string, so the base wins
    assert.equal(sessionNameFromPath('/tmp/.wysiwyl'), '.wysiwyl');
});

test('imageNameFromFileName strips the image extension', () => {
    assert.equal(imageNameFromFileName('paysage.jpg'), 'paysage');
    assert.equal(imageNameFromFileName('Photo.PNG'), 'Photo');
});

test('imageNameFromFileName keeps dots inside the name and drops only the last extension', () => {
    assert.equal(imageNameFromFileName('live.set.v2.png'), 'live.set.v2');
});

test('imageNameFromFileName accepts a path and Windows separators', () => {
    assert.equal(imageNameFromFileName('/Users/me/My Image.jpeg'), 'My Image');
    assert.equal(imageNameFromFileName('C:\\Pictures\\Set 01.bmp'), 'Set 01');
});

test('imageNameFromFileName keeps a name without extension', () => {
    assert.equal(imageNameFromFileName('plain'), 'plain');
});

test('imageNameFromFileName keeps a dotfile whole', () => {
    assert.equal(imageNameFromFileName('.png'), '.png');
});

test('imageNameFromFileName handles an empty input', () => {
    assert.equal(imageNameFromFileName(''), '');
    assert.equal(imageNameFromFileName(null), '');
});
