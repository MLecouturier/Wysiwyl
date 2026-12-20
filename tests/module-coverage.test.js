// Module coverage contract: every module of src/js is either covered by a test
// (imported by a file of tests/) or listed below as DOM/IPC-bound. The list is
// a ratchet: when a module gains a test, its entry must go, and a new module
// without a test fails here instead of drifting silently.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (p) => readFileSync(join(root, p), 'utf8');

function walk(dir, ext) {
    return readdirSync(join(root, dir)).flatMap(name => {
        const rel = join(dir, name);
        if (statSync(join(root, rel)).isDirectory()) return walk(rel, ext);
        return rel.endsWith(ext) ? [rel] : [];
    });
}

const modules = walk('src/js', '.js');

// Modules no node test can import: they touch the DOM, the Tauri globals or
// both at import time (querySelector, window.__TAURI__, getComputedStyle).
// Each entry needs a test the day its logic is extracted into a pure helper.
const DOM_ONLY = [
    'src/js/main.js',              // composition root: wires every module
    'src/js/audio/metronome-lead.js', // rAF scheduler, pure bound covered through cursor-lead
    'src/js/core/templates.js',    // fetch + <template> parsing
    'src/js/image/editor.js',      // canvas preview, crop/transform panels
    'src/js/image/lfo.js',         // canvas graphs, rAF loop, popover
    'src/js/image/zoom.js',        // pointer/wheel gestures on the viewer
    'src/js/mirror/controls.js',   // builds the effect panel from the registry
    'src/js/mirror/view.js',       // projection window entry (canvases, IPC)
    'src/js/mirror/window.js',     // opens/closes the Tauri window, monitors
    'src/js/core/notice.js',       // status line: one DOM element and its timer
    'src/js/synth/cards.js',       // builds a card from the HTML template
    'src/js/synth/highlight.js',   // highlight canvas + IPC (state is tested through highlight-model.js)
    'src/js/synth/menu.js',        // popover + copy modal
    'src/js/synth/scenes.js',      // scene rows, drag & drop, launch IPC
];

// Modules imported (directly) by at least one test.
function testedModules() {
    const covered = new Map(); // module -> test file
    for (const file of walk('tests', '.test.js')) {
        const src = read(file);
        for (const m of src.matchAll(/from\s+'\.\.\/(src\/js\/[\w/.-]+)'/g)) {
            if (!covered.has(m[1])) covered.set(m[1], file);
        }
    }
    return covered;
}

test('every src/js module is covered by a test or explicitly listed as DOM-only', () => {
    const covered = testedModules();
    for (const module of modules) {
        const listed = DOM_ONLY.includes(module);
        assert.ok(
            listed || covered.has(module),
            `${module} has no test: add one under tests/, or list it in DOM_ONLY with a reason`,
        );
    }
});

test('the DOM-only list holds existing modules that no test imports', () => {
    const covered = testedModules();
    for (const module of DOM_ONLY) {
        assert.ok(modules.includes(module), `${module} is listed but does not exist`);
        assert.ok(
            !covered.has(module),
            `${module} is imported by ${covered.get(module)}: drop it from DOM_ONLY`,
        );
    }
});

test('the DOM-only list has no duplicates', () => {
    assert.equal(new Set(DOM_ONLY).size, DOM_ONLY.length);
});
