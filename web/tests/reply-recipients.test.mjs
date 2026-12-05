import assert from 'node:assert/strict';
import test from 'node:test';
import { replyRecipients } from '../js/reply.js';

const account = { email: 'me@example.com', aliases: ['alias@example.com'] };

test('reply to an incoming message prefers Reply-To and omits every own address', () => {
  const recipients = replyRecipients(
    {
      from: { email: 'sender@example.net' },
      reply_to: { email: 'replies@example.net' },
      to: [{ email: 'Me@Example.com' }, { email: 'alias@example.com' }],
    },
    false,
    account,
  );

  assert.deepEqual(recipients, { to: ['replies@example.net'], cc: [] });
});

test('reply recipient resolution accepts the Rust camelCase wire field', () => {
  const recipients = replyRecipients(
    {
      from: { email: 'sender@example.net' },
      replyTo: { email: 'replies@example.net' },
    },
    false,
    account,
  );

  assert.deepEqual(recipients, { to: ['replies@example.net'], cc: [] });
});

test('reply all removes primary and alias addresses and de-duplicates recipients', () => {
  const recipients = replyRecipients(
    {
      from: { email: 'sender@example.net' },
      to: [
        { email: 'ME@example.com' },
        { email: 'other@example.org' },
        { email: 'sender@example.net' },
      ],
      cc: [
        { email: 'Alias@example.com' },
        { email: 'other@example.org' },
        { email: 'copy@example.org' },
      ],
    },
    true,
    account,
  );

  assert.deepEqual(recipients, {
    to: ['sender@example.net', 'other@example.org'],
    cc: ['copy@example.org'],
  });
});

test('replying to our own sent message targets its external recipients', () => {
  const recipients = replyRecipients(
    {
      from: { email: 'alias@example.com' },
      to: [{ email: 'person@example.net' }, { email: 'me@example.com' }],
      cc: [{ email: 'copy@example.org' }, { email: 'ME@example.com' }],
    },
    true,
    account,
  );

  assert.deepEqual(recipients, {
    to: ['person@example.net'],
    cc: ['copy@example.org'],
  });
});
