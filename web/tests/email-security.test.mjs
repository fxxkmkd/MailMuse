import assert from 'node:assert/strict';
import test from 'node:test';
import { BLOCKED_EMAIL_CSP, REMOTE_IMAGES_EMAIL_CSP, blockedEmailPolicyTag, decodeCssEscapes, findRemoteCssImage, sanitizeEmailCss } from '../js/email-security.js';

test('decodes CSS hexadecimal and single-character escapes before sanitizing', () => {
  assert.equal(decodeCssEscapes('u\\72l(https://tracker.example/pixel)'), 'url(https://tracker.example/pixel)');
  assert.equal(decodeCssEscapes('\\75\\72\\6c(//tracker.example/pixel)'), 'url(//tracker.example/pixel)');
  assert.equal(decodeCssEscapes('u\\\nrl'), 'url');
});

test('blocked email CSS removes escaped remote URL functions', () => {
  const raw = 'background-image:u\\72l(https://tracker.example/pixel);color:red';
  assert.equal(findRemoteCssImage(raw), 'https://tracker.example/pixel');
  const sanitized = sanitizeEmailCss(raw, { stripRemoteUrls: true });
  assert.doesNotMatch(sanitized, /tracker\.example/i);
  assert.match(sanitized, /color:red/i);
  assert.doesNotMatch(sanitizeEmailCss('background:u/**/rl(https://tracker.example/x)', { stripRemoteUrls: true }), /tracker\.example/i);
  assert.doesNotMatch(sanitizeEmailCss('background:-webkit-image-set("https://tracker.example/x" 1x)', { stripRemoteUrls: true }), /tracker\.example/i);
});

test('blocked email frames deny remote images until the user enables them', () => {
  assert.match(BLOCKED_EMAIL_CSP, /default-src 'none'/);
  assert.match(BLOCKED_EMAIL_CSP, /img-src data: cid:/);
  assert.doesNotMatch(BLOCKED_EMAIL_CSP, /https?:/i);
  assert.match(BLOCKED_EMAIL_CSP, /style-src 'unsafe-inline'/);
  assert.match(BLOCKED_EMAIL_CSP, /form-action 'none'/);
  assert.match(BLOCKED_EMAIL_CSP, /frame-src 'none'/);
  assert.match(BLOCKED_EMAIL_CSP, /object-src 'none'/);
  assert.match(blockedEmailPolicyTag(true), /http-equiv="Content-Security-Policy"/);
  assert.doesNotMatch(blockedEmailPolicyTag(true), /https?:/i);
  assert.match(REMOTE_IMAGES_EMAIL_CSP, /img-src data: cid: http: https:/);
  assert.match(blockedEmailPolicyTag(false), /img-src data: cid: http: https:/);
});
