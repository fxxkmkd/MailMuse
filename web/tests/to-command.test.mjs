// Contract test: every Tauri command the frontend invokes must be invoked
// with exactly the argument keys its Rust signature declares.
//
// Tauri binds command parameters by name. A command declared as
// `fn create_account(state, body: NewAccount)` therefore has to be called as
// `invoke('create_account', { body: {...} })`; sending the fields at the top
// level fails at runtime with "command create_account missing required key
// body" — an error that name-only checks cannot see, and that cost a release.
//
// So this test does two things the Rust-side parity test does not:
//   1. it *executes* the real `toCommand()` with realistic calls, and
//   2. it derives the expected keys from `src-tauri/src/api.rs` itself, so a
//      renamed parameter on either side fails here instead of in the app.
//
// Run with: node --test web/tests/

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';

// `api.js` is a browser ES module: it touches `window` and `location` while
// loading. Give it the minimal globals it reads at import time.
globalThis.window = {};
globalThis.location = { search: '' };

const here = path.dirname(fileURLToPath(import.meta.url));
const { toCommand } = await import(pathToFileURL(path.join(here, '..', 'js', 'api.js')).href);

/* ------------------------------------------------------------ Rust side */

const INJECTED = new Set(['state', 'app', 'window', 'webview_window', 'handle']);

const camel = (name) => name.replace(/_([a-z0-9])/g, (_, c) => c.toUpperCase());

/** Command name -> sorted list of non-injected parameter names, camelCased. */
function backendCommands() {
  const src = readFileSync(path.join(here, '..', '..', 'src-tauri', 'src', 'api.rs'), 'utf8');
  const out = {};
  const re = /#\[tauri::command\]\s*pub\s+(?:async\s+)?fn\s+(\w+)\s*\(([\s\S]*?)\)\s*(?:->|\{)/g;
  for (const match of src.matchAll(re)) {
    const params = match[2]
      .trim()
      // Split on top-level commas only: a top-level comma is always followed
      // by `name:` or `mut name:`; commas inside `<_, Arc<T>>` are not.
      .split(/\s*,\s*(?=(?:mut\s+)?\w+\s*:)/)
      .map((p) => p.replace(/^mut\s+/, '').split(':')[0].trim())
      // `_state` is the same injected `State` with Rust's "intentionally
      // unused" prefix, so strip leading underscores before the lookup.
      .filter((name) => name && !INJECTED.has(name.replace(/^_+/, '')))
      .map(camel);
    out[match[1]] = params.sort();
  }
  return out;
}

/** Keys as Tauri sees them after the JSON round trip (undefined is dropped). */
const wireKeys = (args) => Object.keys(JSON.parse(JSON.stringify(args))).sort();

/* --------------------------------------------------------- Frontend side */

const { calls } = await import(pathToFileURL(path.join(here, 'calls.mjs')).href);

/* ------------------------------------------------------------------ tests */

test('every frontend call sends exactly the keys its Rust command declares', () => {
  const backend = backendCommands();
  for (const [path, options] of calls) {
    const [command, args] = toCommand(path, options);
    assert.ok(backend[command], `frontend invokes "${command}" but api.rs does not register it (${path})`);
    assert.deepEqual(
      wireKeys(args),
      backend[command],
      `"${command}" (${path}): argument keys differ from the Rust signature`,
    );
  }
});

test('a wrapped body reaches the backend unchanged', () => {
  for (const [path, options] of calls) {
    if (!options?.body) continue;
    const [command, args] = toCommand(path, options);
    if (args && 'body' in args) {
      assert.deepEqual(args.body, options.body, `"${command}" must forward the request body as-is`);
    }
  }
});

test('filters passed in the URL are not dropped', () => {
  const [, oauth] = toCommand('/oauth/start?provider=google');
  assert.equal(oauth.body.provider, 'google');

  const [, models] = toCommand('/ai/models?provider=openai');
  assert.equal(models.query.provider, 'openai');

  // An explicit `query` wins over the same key in the URL.
  const [, both] = toCommand('/oauth/start?provider=google', { query: { provider: 'microsoft' } });
  assert.equal(both.body.provider, 'microsoft');
  assert.equal(both.body.loginHint, undefined);
  const [, hinted] = toCommand('/oauth/start', { query: { provider: 'google', loginHint: 'ada@example.com' } });
  assert.equal(hinted.body.loginHint, 'ada@example.com');
});

test('frontend and backend expose the same set of commands', () => {
  const backend = new Set(Object.keys(backendCommands()));
  const frontend = new Set(calls.map(([path, options]) => toCommand(path, options)[0]));

  const onlyBackend = [...backend].filter((c) => !frontend.has(c));
  const onlyFrontend = [...frontend].filter((c) => !backend.has(c));
  assert.deepEqual(onlyBackend, [], 'registered commands the frontend never calls');
  assert.deepEqual(onlyFrontend, [], 'frontend calls that are never registered');
});
