// Morrow syntax colors and terminal-style output, built as DOM nodes (never HTML text).

import { h, tok } from "./dom.js";

const KEYWORDS = new Set([
  "import", "pub", "const", "patch", "record", "enum", "fn", "extern", "let", "mut", "if", "else",
  "match", "for", "in", "while", "break", "continue", "return", "true", "false", "test", "mock",
  "impl", "pure", "uses", "self", "expect", "type", "as",
]);
const TOKEN_RE = /(\/\/.*$)|(f?"(?:[^"\\]|\\.)*"?|\bb'(?:\\x[0-9A-Fa-f]{2}|\\.|[^'\\])')|(\b0[xX][0-9A-Fa-f_]+\b|\b0[bB][01_]+\b|\b0[oO][0-7_]+\b|\b\d[\d_]*(?:\.\d+)?\b)|([A-Za-z_][A-Za-z0-9_]*)|(\s+)|([^\sA-Za-z0-9_"/]+|\/)/g;

// One source line as a list of text and colored <span> nodes.
export function highlightLine(line) {
  const out = [];
  let match;
  TOKEN_RE.lastIndex = 0;
  while ((match = TOKEN_RE.exec(line)) !== null) {
    if (match[0] === "") { TOKEN_RE.lastIndex++; continue; }
    const [text, comment, string, number, ident] = match;
    if (comment) out.push(tok("cm", text));
    else if (string) out.push(tok("str", text));
    else if (number) out.push(tok("num", text));
    else if (ident) {
      const rest = line.slice(TOKEN_RE.lastIndex);
      if (KEYWORDS.has(ident)) out.push(tok("kw", ident));
      else if (/^[A-Z]/.test(ident)) out.push(tok("ty", ident));
      else if (/^\s*\(/.test(rest)) out.push(tok("fn", ident));
      else out.push(ident);
    } else out.push(text);
  }
  return out;
}

// A whole source text, one highlighted line per row.
export function highlightSource(source) {
  const out = [];
  String(source).split("\n").forEach((line, i) => {
    if (i > 0) out.push("\n");
    out.push(...highlightLine(line));
  });
  return out;
}

function joinLines(text, renderLine) {
  const out = [];
  String(text).split("\n").forEach((line, i) => {
    if (i > 0) out.push("\n");
    out.push(...[renderLine(line)].flat());
  });
  return out;
}

// Color rustc-style rendered diagnostics and traps.
export function renderedNodes(text) {
  return joinLines(text, (line) => {
    if (/^(error|trap)\b/.test(line)) return tok("err", line);
    if (/^warning\b/.test(line)) return tok("num", line);
    if (/^\s*= fix/.test(line)) return tok("ok", line);
    if (/^\s*= help/.test(line)) return tok("ty", line);
    if (/^\s*(-->|at )/.test(line)) return tok("dim", line);
    const caret = /^(\s*\|\s*)(\^+.*)$/.exec(line);
    if (caret) return [caret[1], tok("err", caret[2])];
    const dash = /^(\s*\|\s*)(-{2,}.*)$/.exec(line);
    if (dash) return [dash[1], tok("ty", dash[2])];
    return line;
  });
}

// Color a `+` / `-` / `~` diff as printed by config_diff and reach_diff.
export function diffNodes(text) {
  return joinLines(text, (line) => {
    if (line.startsWith("~ ")) return tok("kw", line);
    if (line.startsWith("+ ")) return tok("ok", line);
    if (line.startsWith("- ")) return tok("err", line);
    if (line.startsWith("---") || line.startsWith("+++")) return tok("dim", line);
    return line;
  });
}

// A <pre> holding rendered compiler or trap output.
export function errorPre(text) {
  return h("pre", { class: "pg-pre is-error" }, renderedNodes(text));
}
