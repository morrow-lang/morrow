// Share links: `#v1.` followed by base64url-encoded JSON.
//
// A link carries data only. Readers pick the fields they know, check each type and
// size, and place strings into form fields as plain text. Nothing from a link is ever
// parsed as HTML or run as code outside the Morrow sandbox.

const PREFIX = "#v1.";
const MAX_HASH_CHARS = 120000;

function toBase64Url(bytes) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function fromBase64Url(text) {
  if (!/^[A-Za-z0-9_-]*$/.test(text)) throw new Error("not base64url");
  const binary = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(binary, (ch) => ch.charCodeAt(0));
}

export function isShareHash(hash) {
  return typeof hash === "string" && hash.startsWith(PREFIX);
}

export function encodeShare(payload) {
  const bytes = new TextEncoder().encode(JSON.stringify({ v: 1, ...payload }));
  return PREFIX + toBase64Url(bytes);
}

// Decode a share hash into a plain object, or null when it is not a valid v1 link.
export function decodeShare(hash) {
  if (!isShareHash(hash) || hash.length > MAX_HASH_CHARS) return null;
  try {
    const bytes = fromBase64Url(hash.slice(PREFIX.length));
    const value = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
    if (value === null || typeof value !== "object" || Array.isArray(value) || value.v !== 1) return null;
    return value;
  } catch {
    return null;
  }
}

// Field readers for decoded links. Each returns `fallback` for a missing or wrong field.
export function shareText(value, maxChars, fallback) {
  return typeof value === "string" && value.length <= maxChars ? value : fallback;
}

export function shareInt(value, min, max, fallback) {
  return Number.isSafeInteger(value) && value >= min && value <= max ? value : fallback;
}

export function shareUrl(hash) {
  return `${location.origin}${location.pathname}${hash}`;
}
