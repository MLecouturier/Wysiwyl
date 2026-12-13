// Quickstart guide contract: the display rule (a dismissed version hides the
// guide, a new one brings it back), the carousel bounds, and the static
// wiring — the template, the bundled screenshots, the locale keys, the footer
// button and the published GitHub guides must all agree.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync, statSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { flatten } from '../src/js/core/i18n.js';
import {
    shouldShowQuickstart, clampStep, nextLabelKey,
} from '../src/js/core/quickstart.js';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (p) => readFileSync(join(root, p), 'utf8');

const STEPS = 5;
const TEMPLATE = 'src/templates/quickstart.html';

test('the guide opens until a version is dismissed, and again on a new one', () => {
    // Never dismissed: empty key
    assert.equal(shouldShowQuickstart({ dismissed: '', current: '2.23.6' }), true);
    // Dismissed for the running version
    assert.equal(shouldShowQuickstart({ dismissed: '2.23.6', current: '2.23.6' }), false);
    // Dismissed for an older version: an update brings the guide back
    assert.equal(shouldShowQuickstart({ dismissed: '2.23.5', current: '2.23.6' }), true);
    // No readable version: showing is the safe default
    assert.equal(shouldShowQuickstart({ dismissed: '2.23.6', current: '' }), true);
    assert.equal(shouldShowQuickstart(), true);
});

test('the carousel never leaves its bounds', () => {
    assert.equal(clampStep(-3, STEPS), 0);
    assert.equal(clampStep(0, STEPS), 0);
    assert.equal(clampStep(4, STEPS), 4);
    assert.equal(clampStep(9, STEPS), 4);
    assert.equal(clampStep(2, 0), 0);
});

test('the main button says Next until the last slide, then Finish', () => {
    assert.equal(nextLabelKey(0, STEPS), 'quickstart.next');
    assert.equal(nextLabelKey(3, STEPS), 'quickstart.next');
    assert.equal(nextLabelKey(4, STEPS), 'quickstart.finish');
    assert.equal(nextLabelKey(0, 1), 'quickstart.finish');
});

test('the template holds one slide and one dot per step, plus the footer controls', () => {
    const tpl = read(TEMPLATE);
    assert.equal((tpl.match(/class="quickstart-slide\b/g) || []).length, STEPS);
    assert.equal((tpl.match(/class="quickstart-dot"/g) || []).length, STEPS);
    // Navigation, dismissal and closing are always reachable
    for (const cls of ['quickstart-prev', 'quickstart-next', 'quickstart-close',
        'quickstart-dismiss-check', 'quickstart-further', 'quickstart-note']) {
        assert.ok(tpl.includes(cls), `the template has no .${cls}`);
    }
    // Exactly one slide is visible on open: the first
    const hiddenSlides = (tpl.match(/class="quickstart-slide hidden"/g) || []).length;
    assert.equal(hiddenSlides, STEPS - 1);
});

test('every bundled screenshot referenced by the template exists', () => {
    const tpl = read(TEMPLATE);
    const sources = [...tpl.matchAll(/src="([^"]+)"/g)].map(m => m[1]);
    assert.equal(sources.length, STEPS);
    for (const src of sources) {
        const path = join(root, 'src', src);
        assert.ok(existsSync(path), `missing screenshot: src/${src}`);
        assert.ok(statSync(path).size > 0, `empty screenshot: src/${src}`);
        assert.match(src, /^assets\/quickstart\/0[1-5]-[a-z]+\.png$/);
    }
});

test('every i18n key of the guide exists in both locales', () => {
    const keys = new Set();
    for (const m of read(TEMPLATE).matchAll(/data-i18n(?:-alt|-title|-aria-label)?="([^"]+)"/g)) {
        keys.add(m[1]);
    }
    for (const m of read('src/js/core/quickstart.js').matchAll(/'quickstart\.[\w.]+'/g)) {
        keys.add(m[0].slice(1, -1));
    }
    assert.ok(keys.size > 10, 'the template and the module expose the guide keys');
    for (const locale of ['en', 'fr']) {
        const dict = flatten(JSON.parse(read(`src/i18n/${locale}.json`)));
        for (const key of keys) {
            assert.ok(dict[key], `${key} is missing from ${locale}.json`);
        }
        // One title, one body and one alt text per slide
        for (const step of ['load', 'synth', 'zones', 'multi', 'play']) {
            for (const part of ['title', 'body', 'alt']) {
                assert.ok(dict[`quickstart.steps.${step}.${part}`],
                    `quickstart.steps.${step}.${part} is missing from ${locale}.json`);
            }
        }
    }
});

test('the guide is wired in the app: template, footer button, startup call', () => {
    // The template is loaded with the others (core/templates.js)
    const templates = read('src/js/core/templates.js');
    assert.match(templates, /'quickstart'/);
    assert.match(templates, /'quickstart': '\.quickstart-modal'/);
    // A footer button reopens it at any time
    assert.match(read('src/index.html'),
        /id="show-quickstart-btn"[^>]*data-i18n-title="quickstart\.open"/);
    // Wired at startup with the shared get_config payload
    const main = read('src/js/main.js');
    assert.match(main, /initQuickstart\(\{ config: configPromise \}\)/);
    assert.match(main, /const configPromise = invoke\('get_config'\)/);
});

test('the published guides exist and point at existing screenshots', () => {
    const guides = ['docs/QUICKSTART.md', 'docs/QUICKSTART.fr.md'];
    const imageLists = [];
    for (const guide of guides) {
        const text = read(guide);
        const paths = [...text.matchAll(/!\[[^\]]*\]\(([^)]+)\)/g)].map(m => m[1]);
        assert.ok(paths.length >= 5, `${guide} shows the five steps`);
        for (const path of paths) {
            assert.ok(!path.includes('://'), `${guide}: local images only`);
            assert.ok(existsSync(join(root, 'docs', path)), `${guide}: missing ${path}`);
        }
        imageLists.push(paths.join(','));
    }
    // Same steps, same images, in the same order in both languages
    assert.equal(imageLists[0], imageLists[1]);
});
