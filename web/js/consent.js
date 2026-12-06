export function modelConsentEndpoint(configuredUrl, defaultUrl) {
  return String(configuredUrl || defaultUrl || '').trim().replace(/\/+$/, '');
}
