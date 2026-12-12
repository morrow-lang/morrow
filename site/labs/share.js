// Share links: a version prefix followed by base64url-encoded JSON.
//
// `#v1.` links carry one playground lab's form fields. They keep working unchanged.
// `#v2.` links carry one live demo: `{ demo, source, inputs, seed, tick }`, checked
// field by field and capped in size. A v2 link never holds credentials or a recorded
// transcript: `inputs` keeps only short, plain values under ordinary names.
//
// A link carries data only. Readers pick the fields they know, check each type and
// size, and place strings into form fields as plain text. Nothing from a link is ever
// parsed as HTML or run as code outside the Morrow sandbox.

const PREFIX = "#v1.";
const PREFIX_V2 = "#v2.";
const MAX_HASH_CHARS = 120000;

// Demos a v2 link may name, and the caps on what it carries.
export const DEMOS = ["tiny-world", "ai-agent", "prod-rule", "replay"];
export const MAX_DEMO_SOURCE = 32768;
export const MAX_DEMO_HASH = 60000;
const MAX_INPUT_KEYS = 16;
const MAX_INPUT_TEXT = 8192;
const MAX_TICK = 1000000;
// Input names that could hold a secret or a recording never travel in a link.
const BLOCKED_INPUT = /token|secret|passw|credential|api[_-]?key|auth|cookie|session|transcript|trace/i;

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

function decodeJson(body) {
  const bytes = fromBase64Url(body);
  return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
}

function encodeJson(prefix, value) {
  return prefix + toBase64Url(new TextEncoder().encode(JSON.stringify(value)));
}

const isPlainObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);

export function isShareHash(hash) {
  return typeof hash === "string" && hash.startsWith(PREFIX);
}

export function encodeShare(payload) {
  return encodeJson(PREFIX, { v: 1, ...payload });
}

// Decode a share hash into a plain object, or null when it is not a valid v1 link.
export function decodeShare(hash) {
  if (!isShareHash(hash) || hash.length > MAX_HASH_CHARS) return null;
  try {
    const value = decodeJson(hash.slice(PREFIX.length));
    if (!isPlainObject(value) || value.v !== 1) return null;
    return value;
  } catch {
    return null;
  }
}

export function isDemoShareHash(hash) {
  return typeof hash === "string" && hash.startsWith(PREFIX_V2);
}

// Keep only short, plain inputs under safe names: strings, finite numbers, booleans,
// and null. Anything else is dropped rather than rejected.
export function sanitizeInputs(inputs) {
  const clean = {};
  if (!isPlainObject(inputs)) return clean;
  for (const key of Object.keys(inputs).slice(0, MAX_INPUT_KEYS)) {
    if (!/^[A-Za-z][A-Za-z0-9_-]{0,39}$/.test(key) || BLOCKED_INPUT.test(key)) continue;
    const value = inputs[key];
    if (typeof value === "string" && value.length <= MAX_INPUT_TEXT) clean[key] = value;
    else if (typeof value === "number" && Number.isFinite(value)) clean[key] = value;
    else if (typeof value === "boolean" || value === null) clean[key] = value;
  }
  return clean;
}

function demoFields(value) {
  if (!isPlainObject(value) || !DEMOS.includes(value.demo)) return null;
  if (typeof value.source !== "string" || value.source.length > MAX_DEMO_SOURCE) return null;
  return {
    v: 2,
    demo: value.demo,
    source: value.source,
    inputs: sanitizeInputs(value.inputs),
    seed: shareInt(value.seed, 0, 0xffffffff, 0),
    tick: shareInt(value.tick, 0, MAX_TICK, 0),
  };
}

// Encode one demo's state as a `#v2.` hash. Returns null when it would not fit.
export function encodeDemoShare({ demo, source, inputs, seed, tick }) {
  const fields = demoFields({ demo, source, inputs, seed, tick });
  if (!fields) return null;
  const hash = encodeJson(PREFIX_V2, fields);
  return hash.length <= MAX_DEMO_HASH ? hash : null;
}

// Decode a `#v2.` hash into `{ v, demo, source, inputs, seed, tick }`, or null.
export function decodeDemoShare(hash) {
  if (!isDemoShareHash(hash) || hash.length > MAX_DEMO_HASH) return null;
  try {
    const value = decodeJson(hash.slice(PREFIX_V2.length));
    if (!isPlainObject(value) || value.v !== 2) return null;
    return demoFields(value);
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
