// Safe DOM construction shared by the playground and the sandbox page.
//
// Nothing in this module parses HTML. Text from the editor, a share link, or the WASM
// runtime only ever becomes a text node or a checked attribute, so it cannot turn into
// markup or script.

export const $ = (sel, root = document) => root.querySelector(sel);
export const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

const SVG_NS = "http://www.w3.org/2000/svg";
const SAFE_LINK = /^(?:\/|#|https:\/\/)/;

function setProp(node, key, value) {
  if (value === null || value === undefined || value === false) return;
  if (/^on/i.test(key) || key === "innerHTML" || key === "outerHTML" || key === "srcdoc") {
    throw new Error(`refusing to set \`${key}\` on a node`);
  }
  if (key === "class") node.setAttribute("class", value);
  else if (key === "dataset") Object.assign(node.dataset, value);
  else if (key === "href") {
    if (!SAFE_LINK.test(value)) throw new Error("links must be site-relative or https");
    node.setAttribute("href", value);
  } else node.setAttribute(key, value === true ? "" : String(value));
}

function append(node, children) {
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

// h("span", { class: "tok-kw" }, "let") builds an element. Strings become text nodes.
export function h(tag, props, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props || {})) setProp(node, key, value);
  return append(node, children);
}

export function svg(tag, props, ...children) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [key, value] of Object.entries(props || {})) setProp(node, key, value);
  return append(node, children);
}

// Replace everything inside `node`.
export function put(node, ...children) {
  node.replaceChildren();
  return append(node, children);
}

// A status badge: badge("Trapped", "err").
export function badge(text, kind) {
  return h("span", { class: `pg-badge ${kind || ""}`.trim() }, text);
}

export function meta(...children) {
  return h("span", { class: "pg-meta" }, ...children);
}

export function code(text) {
  return h("code", null, text);
}

// Plain text where `backticked` spans become <code> elements.
export function withCode(text) {
  return String(text).split("`").map((part, i) => (i % 2 ? code(part) : part));
}

export function tok(kind, text) {
  return h("span", { class: `tok-${kind}` }, text);
}
