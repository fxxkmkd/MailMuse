import assert from 'node:assert/strict';
import test from 'node:test';
import { modelConsentEndpoint } from '../js/consent.js';

test('model consent uses and normalizes the backend default when Base URL is blank', () => {
  assert.equal(modelConsentEndpoint('', 'https://api.example.com/v1/'), 'https://api.example.com/v1');
  assert.equal(modelConsentEndpoint('  http://127.0.0.1:11434/// ', 'https://unused.example'), 'http://127.0.0.1:11434');
});
