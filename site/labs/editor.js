// Code editor: a transparent <textarea> over a highlighted <pre>, with a line gutter.

import { h, put } from "./dom.js";
import { highlightLine } from "./syntax.js";

// Wire up an editor from its three elements. Returns the editor object.
export function createEditor({ input, hl, gutter }) {
  const editor = {
    input,
    errLines: new Set(),
    currentLine: 0,
    onChange: null,
    get value() { return input.value; },
    // Replace the text without firing onChange.
    set(value) {
      input.value = value;
      render();
    },
    markErrors(lines) {
      editor.errLines = new Set(lines);
      render();
    },
    // Highlight the line the debugger stands on (0 clears it) and keep it in view.
    markCurrent(line) {
      if (editor.currentLine === line) return;
      editor.currentLine = line;
      render();
      const row = line ? hl.querySelector(".ln-cur") : null;
      if (row && row.scrollIntoView) row.scrollIntoView({ block: "nearest", inline: "nearest" });
    },
    clearMarks() {
      editor.errLines = new Set();
      editor.currentLine = 0;
    },
  };

  function render() {
    const lines = input.value.split("\n");
    const rows = [];
    const numbers = [];
    lines.forEach((line, i) => {
      const n = i + 1;
      const isError = editor.errLines.has(n);
      const isCurrent = editor.currentLine === n;
      const cls = `ln${isError ? " ln-err" : ""}${isCurrent ? " ln-cur" : ""}`;
      const nodes = highlightLine(line);
      rows.push(h("span", { class: cls }, nodes.length ? nodes : " "), "\n");
      numbers.push(h("span", { class: isError ? "g-err" : isCurrent ? "g-cur" : null }, String(n)));
      if (i < lines.length - 1) numbers.push("\n");
    });
    put(hl, rows);
    put(gutter, numbers);
  }

  input.addEventListener("input", () => {
    render();
    if (editor.onChange) editor.onChange();
  });
  input.addEventListener("keydown", (event) => {
    if (event.key !== "Tab" || event.shiftKey || event.ctrlKey || event.metaKey || event.altKey) return;
    event.preventDefault();
    const { selectionStart: start, selectionEnd: end } = input;
    input.value = `${input.value.slice(0, start)}    ${input.value.slice(end)}`;
    input.selectionStart = input.selectionEnd = start + 4;
    input.dispatchEvent(new Event("input"));
  });

  return editor;
}
