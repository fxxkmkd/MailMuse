import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import vm from 'node:vm';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = readFileSync(path.join(here, '..', 'js', 'app.js'), 'utf8').replace(/\r\n/g, '\n');

function functionSource(name, endMarker) {
  const start = app.indexOf(`async function ${name}(`);
  const end = app.indexOf(endMarker, start);
  assert.notEqual(start, -1, `${name} must exist`);
  assert.notEqual(end, -1, `${name} boundary must exist`);
  return app.slice(start, end);
}

test('frameless titlebar drags from blank areas and leaves controls clickable', async () => {
  let pointerDown;
  let dragCount = 0;
  const topbar = { addEventListener(_type, handler) { pointerDown = handler; } };
  const controls = { hidden: true };
  const button = { addEventListener() {}, setAttribute() {} };
  const context = {
    Element: class {
      constructor(interactive = false) { this.interactive = interactive; }
      closest() { return this.interactive ? {} : null; }
    },
    window: {
      __TAURI__: {
        window: {
          getCurrentWindow: () => ({
            startDragging: () => { dragCount += 1; return Promise.resolve(); },
            isDecorated: async () => false,
            isMaximized: async () => false,
            minimize: async () => {},
            toggleMaximize: async () => {},
            close: async () => {},
            onResized: async () => {},
          }),
        },
      },
    },
    document: { documentElement: { classList: { toggle() {} } } },
    $: (selector) => ({
      '#win-controls': controls,
      '#topbar': topbar,
      '#win-max-icon use': { setAttribute() {} },
      '#win-min': button,
      '#win-max': button,
      '#win-close': button,
    })[selector],
  };
  const source = `${functionSource('initWindowControls', '\n/* ------------------------------------------------------------------ renders */')}\ninitWindowControls`;
  const initWindowControls = vm.runInNewContext(source, context);
  await initWindowControls();

  pointerDown({ button: 0, isPrimary: true, target: new context.Element() });
  pointerDown({ button: 0, isPrimary: true, target: new context.Element(true) });
  pointerDown({ button: 2, isPrimary: true, target: new context.Element() });

  assert.equal(dragCount, 1);
  assert.equal(controls.hidden, false);
});

test('startup window is shown only after the initial shell geometry is measured', async () => {
  const order = [];
  const current = { show: async () => { order.push('show'); } };
  const context = {
    runtime: { tauri: true },
    window: { __TAURI__: { window: { getCurrentWindow: () => current } } },
    document: { documentElement: { getBoundingClientRect: () => order.push('document') } },
    $: () => ({ getBoundingClientRect: () => order.push('app') }),
  };
  const source = `${functionSource('revealMainWindow', '\nfunction getSavedLanguage()')}\nrevealMainWindow`;
  const revealMainWindow = vm.runInNewContext(source, context);
  await revealMainWindow();

  assert.deepEqual(order, ['document', 'app', 'show']);
});
