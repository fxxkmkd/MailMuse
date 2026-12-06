/** Decode CSS escapes before inspecting untrusted email styles. */
export function decodeCssEscapes(css) {
  return String(css || '')
    .replace(/\\([0-9a-f]{1,6})(?:\r\n|[\t\n\r\f ])?/gi, (_match, hex) => {
      const codePoint = Number.parseInt(hex, 16);
      if (!codePoint || codePoint > 0x10ffff || (codePoint >= 0xd800 && codePoint <= 0xdfff)) return '\ufffd';
      return String.fromCodePoint(codePoint);
    })
    .replace(/\\\r\n|\\[\n\r\f]/g, '')
    .replace(/\\(.)/gs, '$1');
}

/**
 * Scrub CSS that came from an email. When remote content is blocked, CSS
 * escapes are decoded first so spellings such as `u\\72l(https://…)` cannot
 * evade the URL filter. The iframe CSP remains the final network boundary.
 */
export function sanitizeEmailCss(css, { stripRemoteUrls = false } = {}) {
  let out = decodeCssEscapes(css)
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/@import[^;]*;?/gi, '')
    .replace(/expression\s*\(/gi, 'none(')
    .replace(/url\(\s*['"]?\s*(javascript|vbscript|data:text\/html)[^)]*\)/gi, 'none')
    .replace(/(behavior|-moz-binding)\s*:[^;}]*;?/gi, '')
    .replace(/position\s*:\s*fixed/gi, 'position:static');
  if (stripRemoteUrls) {
    out = out
      .replace(/(?:-webkit-)?image-set\s*\([^)]*\)/gi, 'none')
      .replace(/url\(\s*['"]?\s*(https?:)?\/\//gi, 'none(')
      .replace(/none\([^)]*\)/g, 'none');
  }
  return out;
}

// Every message frame is isolated by CSP. The blocked policy permits only
// local images; an explicit user action rebuilds the frame with remote images.
const EMAIL_CSP_BASE = "default-src 'none'; style-src 'unsafe-inline'; font-src data:; form-action 'none'; base-uri 'none'; object-src 'none'; frame-src 'none';";
export const BLOCKED_EMAIL_CSP = `${EMAIL_CSP_BASE} img-src data: cid:;`;
export const REMOTE_IMAGES_EMAIL_CSP = `${EMAIL_CSP_BASE} img-src data: cid: http: https:;`;

export function findRemoteCssImage(css) {
  const decoded = decodeCssEscapes(css).replace(/\/\*[\s\S]*?\*\//g, '');
  const match = /url\(\s*['"]?\s*((?:https?:)?\/\/[^)'"\s]+)['"]?\s*\)/i.exec(decoded);
  return match?.[1] || '';
}

export function blockedEmailPolicyTag(blockRemote) {
  const policy = blockRemote ? BLOCKED_EMAIL_CSP : REMOTE_IMAGES_EMAIL_CSP;
  return `<meta http-equiv="Content-Security-Policy" content="${policy}">`;
}
