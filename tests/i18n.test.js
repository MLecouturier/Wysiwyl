// Unit tests for the dictionary helpers of the i18n module
// (src/js/core/i18n.js): the flattening of the locale files into
// dot-separated keys, and the lookup with fallback + interpolation that
// t() binds to the loaded dictionaries. The DOM-facing parts (fetch,
// localStorage, applyTranslations) are out of scope for the node runner.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { flatten, translate } from '../src/js/core/i18n.js';

test('flatten turns a nested dictionary into dot-separated keys', () => {
    assert.deepEqual(
        flatten({ a: { b: 'x', c: { d: 'y' } }, e: 'z' }),
        { 'a.b': 'x', 'a.c.d': 'y', e: 'z' },
    );
});

test('flatten keeps arrays as leaves and drops empty namespaces', () => {
    // A locale value is never a namespace when it is a list: the key is the
    // value itself (no "a.0", "a.1" keys).
    assert.deepEqual(flatten({ list: ['one', 'two'] }), { list: ['one', 'two'] });
    // An object holding no leaf is a namespace with nothing in it: it yields
    // no key at all (a lookup on it would find nothing either way).
    assert.deepEqual(flatten({ empty: {} }), {});
    assert.deepEqual(flatten({}), {});
});

test('flatten honours a prefix and a pre-filled accumulator', () => {
    const out = { existing: 'kept' };
    assert.deepEqual(
        flatten({ b: 'x' }, 'a', out),
        { existing: 'kept', 'a.b': 'x' },
    );
});

test('translate returns the active locale value, then the fallback one', () => {
    const fr = { 'a.b': 'valeur' };
    const en = { 'a.b': 'value', 'only.en': 'english only' };
    assert.equal(translate(fr, en, 'a.b'), 'valeur');
    // Missing from the active locale: the fallback dictionary answers
    assert.equal(translate(fr, en, 'only.en'), 'english only');
});

test('translate falls back to the key itself, so a gap stays visible', () => {
    assert.equal(translate({}, {}, 'missing.key'), 'missing.key');
    assert.equal(translate(undefined, undefined, 'missing.key'), 'missing.key');
});

test('translate interpolates every {param} occurrence', () => {
    const dict = { tpl: '{n} + {n} = {sum}', one: '{a}' };
    assert.equal(translate(dict, {}, 'tpl', { n: 2, sum: 4 }), '2 + 2 = 4');
    // Values are stringified (numbers, booleans)
    assert.equal(translate(dict, {}, 'one', { a: 0 }), '0');
    assert.equal(translate(dict, {}, 'one', { a: false }), 'false');
});

test('translate leaves an unknown placeholder and ignores extra params', () => {
    const dict = { tpl: '{known} {unknown}' };
    assert.equal(translate(dict, {}, 'tpl', { known: 'x' }), 'x {unknown}');
    // An extra parameter that the template does not use changes nothing
    assert.equal(translate(dict, {}, 'tpl', { known: 'x', extra: 'y' }), 'x {unknown}');
});

test('translate prefers the active locale even for a falsy value', () => {
    // A deliberately empty translation is a translation (it must not fall
    // back to English): only a missing key does.
    assert.equal(translate({ k: '' }, { k: 'english' }, 'k'), '');
    assert.equal(translate({ k: '0' }, { k: 'english' }, 'k'), '0');
});
