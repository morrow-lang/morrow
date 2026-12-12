// Static file server for site/ that applies the rules in site/_headers, so local and
// headless checks see the same Content-Security-Policy as the deployed site.
//
//   node site/tests/serve.mjs [port]

import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize, sep } from "node:path";
import { fileURLToPath } from "node:url";

export const SITE_DIR = normalize(join(fileURLToPath(new URL(".", import.meta.url)), ".."));

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".mp4": "video/mp4",
  ".vtt": "text/vtt; charset=utf-8",
  ".wasm": "application/wasm",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
};

// Parse the Cloudflare `_headers` format: a path pattern, then indented `Name: value` lines.
export function parseHeaderRules(text) {
  const rules = [];
  let current = null;
  for (const line of text.split("\n")) {
    if (!line.trim() || line.trim().startsWith("#")) continue;
    if (!/^\s/.test(line)) {
      current = { pattern: line.trim(), headers: [] };
      rules.push(current);
    } else if (current) {
      const colon = line.indexOf(":");
      current.headers.push([line.slice(0, colon).trim(), line.slice(colon + 1).trim()]);
    }
  }
  return rules;
}

function matches(pattern, path) {
  return pattern.endsWith("*") ? path.startsWith(pattern.slice(0, -1)) : pattern === path;
}

// Start serving. Resolves { port, close }.
export async function serve(port = 0) {
  const rules = parseHeaderRules(await readFile(join(SITE_DIR, "_headers"), "utf8"));
  const server = createServer(async (req, res) => {
    const path = decodeURIComponent(new URL(req.url, "http://localhost").pathname);
    const file = normalize(join(SITE_DIR, path.endsWith("/") ? `${path}index.html` : path));
    if (file !== SITE_DIR && !file.startsWith(SITE_DIR + sep)) {
      res.writeHead(403).end("forbidden");
      return;
    }
    for (const rule of rules) {
      if (matches(rule.pattern, path)) for (const [name, value] of rule.headers) res.setHeader(name, value);
    }
    try {
      const body = await readFile(file);
      res.writeHead(200, { "Content-Type": TYPES[extname(file)] || "application/octet-stream" }).end(body);
    } catch {
      res.writeHead(404, { "Content-Type": "text/plain" }).end("not found");
    }
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return { port: server.address().port, close: () => new Promise((resolve) => server.close(resolve)) };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { port } = await serve(Number(process.argv[2]) || 8788);
  console.log(`serving site/ with _headers at http://127.0.0.1:${port}/`);
}
