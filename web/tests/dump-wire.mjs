// Prints the exact argument objects the frontend would put on the wire for
// every sample call, as one JSON array of `{ command, args }`.
//
// Consumed by the Rust unit test at the bottom of `src-tauri/src/api.rs`,
// which deserialises each payload into the real request struct. JSON round
// trip on purpose: it drops `undefined` keys the same way `invoke()` does.
//
// Usage: node web/tests/dump-wire.mjs

import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';

globalThis.window = {};
globalThis.location = { search: '' };

const here = path.dirname(fileURLToPath(import.meta.url));
const { toCommand } = await import(pathToFileURL(path.join(here, '..', 'js', 'api.js')).href);
const { calls } = await import(pathToFileURL(path.join(here, 'calls.mjs')).href);

const wire = calls.map(([route, options]) => {
  const [command, args] = toCommand(route, options);
  return { command, route, args: JSON.parse(JSON.stringify(args)) };
});

process.stdout.write(JSON.stringify(wire));
