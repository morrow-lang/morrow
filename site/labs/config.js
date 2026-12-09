// Lab 02, Config Studio: one pure evaluation rendered as YAML, TOML, KDL, JSON, and a
// JSON Schema, plus a semantic diff against a baseline.

import { $, $$, badge, meta, put, tok } from "./dom.js";
import { copyText, debounce, fmtBytes, fmtInt, fmtMs } from "./format.js";
import { diffNodes, renderedNodes } from "./syntax.js";
import { tweakConfig } from "./presets.js";

export function createConfigLab(ctx) {
  const { editor, rpc } = ctx;
  const outPre = $("#cfg-out");
  const status = $("#cfg-status");
  const shaEl = $("#cfg-sha");
  const diffPre = $("#cfg-diff");
  const baseLabel = $("#cfg-base-label");
  let format = "yaml";
  let last = null;
  let baseline = null;
  let seq = 0;

  function body() {
    if (!last) return "";
    switch (format) {
      case "yaml": return last.yaml;
      case "toml": return last.toml || `# TOML cannot represent this value\n# ${last.toml_error || ""}`;
      case "kdl": return last.kdl || `// KDL cannot represent this value\n// ${last.kdl_error || ""}`;
      case "json": return last.json_pretty;
      case "schema": return JSON.stringify(last.json_schema, null, 2);
      default: return "";
    }
  }

  function show() {
    $$("[data-cfg-fmt]").forEach((b) => b.classList.toggle("active", b.dataset.cfgFmt === format));
    if (last) outPre.textContent = body();
  }

  async function diff() {
    if (!last || !baseline) {
      put(diffPre, tok("dim", "Set a baseline, then edit the config to see a semantic diff."));
      return;
    }
    const res = await rpc("config_diff", { old_json: baseline, new_json: last.json });
    if (!res.ok) {
      put(diffPre, res.error || "diff failed");
    } else if (res.diff.identical) {
      put(diffPre, tok("ok", "identical"), " to baseline ", tok("dim", `sha256:${res.diff.new_sha256}`),
        "\n", tok("dim", "Try a tweak button above, or change a value in the editor."));
    } else {
      put(diffPre, diffNodes(res.rendered));
    }
  }

  async function evaluate() {
    const mine = ++seq;
    const res = await rpc("config_eval", { root: "main", sources: ctx.sources() });
    if (mine !== seq || !ctx.isActive()) return;
    if (res.ok) {
      last = res;
      if (!baseline) {
        baseline = res.json;
        baseLabel.textContent = `Baseline: preset (sha256 ${res.sha256.slice(0, 12)})`;
      }
      editor.markErrors([]);
      put(status, badge("Evaluated", "ok"), meta("pure, no host calls"));
      shaEl.textContent = res.sha256;
      shaEl.title = `Canonical SHA-256: ${res.sha256}`;
      $("#cfg-fuel").textContent = fmtInt(res.fuel_used);
      $("#cfg-mem").textContent = fmtBytes(res.mem_peak);
      $("#cfg-time").textContent = fmtMs(res.elapsedMs || 0);
      outPre.classList.remove("is-error");
      show();
      diff();
      return;
    }
    last = null;
    const diags = res.diagnostics || [];
    editor.markErrors(diags.filter((d) => d.module === "main").map((d) => d.line));
    put(status, badge(res.trap ? "Trapped" : "Rejected", "err"), meta("no output was produced"));
    outPre.classList.add("is-error");
    put(outPre, renderedNodes(res.rendered || res.error || "evaluation failed"));
    put(diffPre, tok("dim", "Fix the config to compare it with the baseline."));
  }

  $$("[data-cfg-fmt]").forEach((b) => {
    b.addEventListener("click", () => { format = b.dataset.cfgFmt; show(); });
  });
  $("#cfg-copy").addEventListener("click", (ev) => copyText(ev.currentTarget, body()));
  $("#cfg-baseline").addEventListener("click", () => {
    if (!last) return;
    baseline = last.json;
    baseLabel.textContent = `Baseline: saved (sha256 ${last.sha256.slice(0, 12)})`;
    diff();
  });
  $$("[data-cfg-tweak]").forEach((b) => {
    b.addEventListener("click", () => {
      const [field, value] = b.dataset.cfgTweak.split("=");
      const next = tweakConfig(editor.value, field, value);
      if (next === null) {
        ctx.flash(`Could not find \`${field}\` in the editor`, "err");
        return;
      }
      editor.set(next);
      evaluate();
    });
  });

  return {
    enter: evaluate,
    onChange: debounce(evaluate, 250),
    reset() { baseline = null; },
  };
}
