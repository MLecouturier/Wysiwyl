// Locale parity: both dictionaries must carry exactly the same keys. A key
// added on one side only would silently fall back to English (or show the raw
// key) in the other language, which the runtime cannot detect.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { flatten, AVAILABLE_LOCALES } from '../src/js/core/i18n.js';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const dictionaries = Object.fromEntries(AVAILABLE_LOCALES.map(({ code, file }) => [
    code,
    flatten(JSON.parse(readFileSync(join(root, 'src/i18n', file), 'utf8'))),
]));

test('the locale files sit next to the declared ones', () => {
    const files = readdirSync(join(root, 'src/i18n')).filter(f => f.endsWith('.json')).sort();
    const declared = AVAILABLE_LOCALES.map(l => l.file).sort();
    assert.deepEqual(files, declared, 'every locale file is declared in AVAILABLE_LOCALES');
});

test('every locale has the same keys', () => {
    const reference = Object.keys(dictionaries.en).sort();
    assert.ok(reference.length > 400, 'the English dictionary is loaded');
    for (const [code, dict] of Object.entries(dictionaries)) {
        const keys = Object.keys(dict).sort();
        const missing = reference.filter(k => !keys.includes(k));
        const extra = keys.filter(k => !reference.includes(k));
        assert.deepEqual({ missing, extra }, { missing: [], extra: [] },
            `${code}.json does not match en.json`);
    }
});

test('every translation is a non-empty string', () => {
    for (const [code, dict] of Object.entries(dictionaries)) {
        for (const [key, value] of Object.entries(dict)) {
            assert.equal(typeof value, 'string', `${code}: ${key} is not a string`);
            assert.ok(value.trim().length > 0, `${code}: ${key} is empty`);
        }
    }
});

test('the same placeholders appear in every language', () => {
    const placeholders = (value) => [...value.matchAll(/\{(\w+)\}/g)].map(m => m[1]).sort();
    for (const key of Object.keys(dictionaries.en)) {
        const expected = placeholders(dictionaries.en[key]);
        for (const [code, dict] of Object.entries(dictionaries)) {
            assert.deepEqual(placeholders(dict[key]), expected,
                `${code}: ${key} does not use the same placeholders`);
        }
    }
});
