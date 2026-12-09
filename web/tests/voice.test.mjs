import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import vm from 'node:vm';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = readFileSync(path.join(here, '..', 'js', 'app.js'), 'utf8').replace(/\r\n/g, '\n');
const start = app.indexOf('let voice = {');
const end = app.indexOf('\nfunction startDictation', start);
assert.notEqual(start, -1, 'voice state must exist');
assert.notEqual(end, -1, 'voice setup boundary must exist');

function createVoiceHarness() {
  const speechSynthesis = {
    cancelCount: 0,
    utterances: [],
    cancel() { this.cancelCount += 1; },
    speak(utterance) { this.utterances.push(utterance); },
  };
  const classes = new Set();
  const button = {
    id: 'message-speak',
    classList: {
      add(value) { classes.add(value); },
      remove(value) { classes.delete(value); },
      contains(value) { return classes.has(value); },
    },
  };
  class FakeUtterance {
    constructor(text) { this.text = text; }
  }
  const context = {
    SpeechSynthesisUtterance: FakeUtterance,
    window: { speechSynthesis },
    state: { settings: { voice: { rate: 1, pitch: 1, language: 'zh-CN' } } },
    toast() {},
    $: () => button,
  };
  const source = `${app.slice(start, end)}\n({ voice, speak, stopSpeaking })`;
  return { ...vm.runInNewContext(source, context), speechSynthesis, button };
}

test('clicking the active message read-aloud control again stops instead of restarting', () => {
  const { voice, speak, speechSynthesis, button } = createVoiceHarness();

  speak('A message to read.', 'en-US', 'message:one', button);
  assert.equal(speechSynthesis.utterances.length, 1);
  assert.equal(voice.speaking, true);
  assert.equal(button.classList.contains('on'), true);

  speak('A message to read.', 'en-US', 'message:one', button);
  assert.equal(speechSynthesis.utterances.length, 1);
  assert.equal(speechSynthesis.cancelCount, 1);
  assert.equal(voice.speaking, false);
  assert.equal(button.classList.contains('on'), false);
});

test('a stale speech completion cannot clear a newer utterance', () => {
  const { voice, speak, speechSynthesis } = createVoiceHarness();

  speak('First message.', 'en-US', 'message:first');
  const first = speechSynthesis.utterances[0];
  speak('Second message.', 'en-US', 'message:second');
  const second = speechSynthesis.utterances[1];

  first.onend();
  assert.equal(voice.speaking, true);
  assert.equal(voice.speechKey, 'message:second');

  second.onend();
  assert.equal(voice.speaking, false);
  assert.equal(voice.speechKey, null);
});
