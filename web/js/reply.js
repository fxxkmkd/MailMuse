/** Resolve reply recipients without adding any address owned by the sending account. */
const normalizeEmail = (email) => String(email || '').trim().toLowerCase();

function ownedAddresses(account) {
  return new Set([account?.email, ...(account?.aliases || [])].map(normalizeEmail).filter(Boolean));
}

/** Reply to one message, or build a de-duplicated reply-all recipient list. */
export function replyRecipients(message, replyAll, account) {
  if (!message) return { to: [], cc: [] };

  const owned = ownedAddresses(account);
  const sentByMe = owned.has(normalizeEmail(message.from?.email));
  const to = [];
  const cc = [];
  const seen = new Set(owned);

  const add = (target, addresses) => {
    for (const address of addresses || []) {
      const email = String(address?.email || '').trim();
      const key = normalizeEmail(email);
      if (!key || seen.has(key)) continue;
      seen.add(key);
      target.push(email);
    }
  };

  if (sentByMe) {
    // Replying to one of our own sent messages should go to its recipients.
    add(to, message.to);
    if (replyAll) add(cc, message.cc);
  } else {
    // The Rust wire model serializes Message.reply_to as `replyTo`; accept the
    // snake_case form too for older cached/demo payloads.
    const author = [message.replyTo || message.reply_to, message.from].find((address) => {
      const email = normalizeEmail(address?.email);
      return email && !owned.has(email);
    });
    add(to, author ? [author] : []);
    if (replyAll) {
      add(to, message.to);
      add(cc, message.cc);
    }
  }

  return { to, cc };
}
