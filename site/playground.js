// Morrow live playground.
//
// Every lab talks to the real compiler and VM through /wasm-worker.js.
// PRESETS is also exported for Node so the release checks can run each preset
// against site/assets/morrow_wasm-0.6.0.wasm.
(() => {
  "use strict";

  // ------------------------------------------------------------------
  // Presets
  // ------------------------------------------------------------------

  const ZDECK_BREAK = `/// Host interface for zdeck, a shell completion engine.
pub record Context {
    words: List<String>,
    current: String,
    cwd: String,
}

pub record Candidate {
    value: String,
    weight: Int = 0,
}

/// Local branch names, most recently used first.
pub extern fn git_branches(cwd: String) -> List<String>
`;

  const ZDECK_TESTS = `/// Host interface for zdeck, a shell completion engine.
pub record Context {
    words: List<String>,
    current: String,
    cwd: String,
}

pub record Candidate {
    value: String,
    weight: Int = 0,
}

/// Local branch names, most recently used first.
pub extern fn git_branches(cwd: String) -> List<String>

/// Value of an environment variable, if the host exposes it.
pub extern fn env(name: String) -> Option<String>
`;

  const HOST_CAPS = `/// Capabilities this host can grant. Plugins see nothing else.
pub extern fn net_fetch(url: String) -> String
pub extern fn git_branches(cwd: String) -> List<String>
`;

  const CAP_PURE_LINE = `    let status = "unknown"`;
  const CAP_NET_LINE = `    let status = host.net_fetch("https://ci.example.com/status/" + branch)`;
  const STEP_LOOP_LINE = "    while true {}";

  const PRESETS = {
    "break-it": {
      title: "Break It",
      file: "complete.mr",
      blurb: "A completer plugin with a field typo and a mutability bug. Morrow rejects both before the plugin loads.",
      root: "main",
      libs: { zdeck: ZDECK_BREAK },
      source: `import zdeck

/// Rank git branches that start with what the user typed.
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let count = 0
    let mut rows: List<zdeck.Candidate> = []
    for branch in zdeck.git_branches(ctx.cwd) {
        if branch.starts_with(ctx.currnt) {
            count += 1
            rows.push(zdeck.Candidate(value: branch, weight: 100 - count))
        }
    }
    rows
}
`,
    },
    config: {
      title: "Config Studio",
      file: "deploy.mr",
      blurb: "A typed deployment config. One pure evaluation renders YAML, TOML, KDL, JSON, and a JSON Schema with a canonical SHA-256.",
      root: "main",
      libs: {},
      source: `import std.duration
import std.size
import std.net

pub record Probe {
    path: String,
    interval_ms: Int,
}

pub record Deployment {
    name: String,
    image: String,
    replicas: Int,
    port: Int,
    timeout_ms: Int,
    memory_limit_bytes: Int,
    allow_cidrs: List<String>,
    health: Probe,
    labels: Map<String, String>,
}

pub fn main() -> Result<Deployment, String> {
    let internal = net.parse_cidr("10.0.0.0/8")?
    let office = net.parse_cidr("192.168.0.0/16")?
    if net.overlaps(internal, office) {
        return Err("allow-list CIDRs overlap")
    }
    let replicas = 3
    if replicas < 1 || replicas > 20 {
        return Err("replicas must be between 1 and 20")
    }
    Ok(Deployment(
        name: "checkout-api",
        image: "ghcr.io/acme/checkout:1.42.0",
        replicas: replicas,
        port: 8080,
        timeout_ms: duration.parse("30s")?,
        memory_limit_bytes: size.parse("512MiB")?,
        allow_cidrs: [net.format_cidr(internal), net.format_cidr(office)],
        health: Probe(path: "/healthz", interval_ms: duration.parse("10s")?),
        labels: ["team": "payments", "tier": "backend"],
    ))
}
`,
    },
    stepper: {
      title: "Fuel Stepper",
      file: "sieve.mr",
      blurb: "Run a script in fixed fuel slices. Pause between slices, cancel any time, and watch a runaway loop hit an exact, deterministic fuel trap.",
      root: "main",
      libs: {},
      fuel: 2000,
      memory: 4096,
      source: `/// Count the primes up to \`n\` with a sieve of Eratosthenes.
fn sieve(n: Int) -> Int {
    let mut composite: List<Bool> = []
    for i in 0..=n {
        composite.push(false)
    }
    let mut count = 0
    for i in 2..=n {
        if !composite[i] {
            count += 1
            let mut j = i * i
            while j <= n {
                composite[j] = true
                j += i
            }
        }
    }
    count
}

pub fn main() -> String {
    let primes = sieve(30)
    f"{primes} primes up to 30"
}
`,
    },
    capabilities: {
      title: "Capability Audit",
      file: "suggest.mr",
      blurb: "The compiler lists every host function each export may reach, before a single instruction runs. Deferred host calls pause the VM until you answer.",
      root: "main",
      libs: { host: HOST_CAPS },
      args: { suggest: '["/repo"]', label: '["main"]', score: '["feat/login"]' },
      replies: {
        "host.git_branches": '["main", "feat/login", "fix/ci"]',
        "host.net_fetch": '"passing"',
      },
      source: `import host

/// Suggest the branch to check out first.
pub fn suggest(cwd: String) -> String {
    let branches = host.git_branches(cwd)
    let Some(first) = branches.first() else {
        return "no branches"
    }
    label(first)
}

/// Label a branch for the completion menu.
pub fn label(branch: String) -> String {
${CAP_PURE_LINE}
    f"{branch} (ci: {status})"
}

/// Shorter names rank higher.
pub fn score(branch: String) -> Int {
    100 - branch.byte_len()
}
`,
    },
    tests: {
      title: "Tests + Mocks",
      file: "zdeck_completer.mr",
      blurb: "Embedded test blocks mock host functions and run in a fresh sandbox each, with exact fuel and peak memory per test.",
      root: "main",
      libs: { zdeck: ZDECK_TESTS },
      source: `import zdeck

fn branch_row(branch: String, default_branch: String) -> zdeck.Candidate {
    if branch == default_branch {
        zdeck.Candidate(value: branch, weight: 1000)
    } else {
        zdeck.Candidate(value: branch, weight: 100 - branch.byte_len())
    }
}

/// Branches matching the typed prefix, default branch first.
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("git") = ctx.words.first() else {
        return []
    }
    let default_branch = zdeck.env("GIT_DEFAULT_BRANCH").unwrap_or("main")
    let pattern = ctx.current + "**"
    zdeck.git_branches(ctx.cwd)
        .filter(|b| b.matches_glob(pattern))
        .map(|b| branch_row(b, default_branch))
        .sort_by_key(|c| -c.weight)
        .slice(0, 12)
}

fn at(words: List<String>, current: String) -> zdeck.Context {
    zdeck.Context(words: words, current: current, cwd: "/repo")
}

fn values(rows: List<zdeck.Candidate>) -> List<String> {
    rows.map(|row| row.value)
}

test "default branch ranks first" {
    mock zdeck.git_branches = |cwd| ["feat/login", "trunk", "fix-typo"]
    mock zdeck.env = |name| Some("trunk")
    assert_eq(complete(at(["git", "switch"], "")) |> values, ["trunk", "fix-typo", "feat/login"])
}

test "prefix glob matches across slashes" {
    mock zdeck.git_branches = |cwd| ["feat/login", "feat/sso", "fix/ci", "main"]
    mock zdeck.env = |name| None
    assert_eq(complete(at(["git", "switch"], "feat")) |> values, ["feat/sso", "feat/login"])
}

test "other commands get nothing" {
    assert_eq(complete(at(["hg"], "")), [])
}

test "host is never asked for other commands" {
    mock zdeck.git_branches = |cwd| ["should-not-run"]
    assert_eq(complete(at(["ls"], "")).len(), 0)
}
`,
    },
  };

  const HELPERS = {
    CAP_PURE_LINE,
    CAP_NET_LINE,
    STEP_LOOP_LINE,
    toggleNetFetch(source) {
      if (source.includes(CAP_NET_LINE)) return source.replace(CAP_NET_LINE, CAP_PURE_LINE);
      if (source.includes(CAP_PURE_LINE)) return source.replace(CAP_PURE_LINE, CAP_NET_LINE);
      return null;
    },
    toggleLoop(source) {
      const marker = "pub fn main() -> String {\n";
      if (source.includes(marker + STEP_LOOP_LINE + "\n")) {
        return source.replace(marker + STEP_LOOP_LINE + "\n", marker);
      }
      if (source.includes(marker)) return source.replace(marker, marker + STEP_LOOP_LINE + "\n");
      return null;
    },
    tweakConfig(source, field, value) {
      const re = new RegExp(`(\\b${field}\\s*[:=]\\s*)\\d+`);
      return re.test(source) ? source.replace(re, `$1${value}`) : null;
    },
    sourcesFor(preset, source) {
      return { ...preset.libs, [preset.root]: source };
    },
  };

  if (typeof module === "object" && module && module.exports) {
    module.exports.PRESETS = PRESETS;
    module.exports.HELPERS = HELPERS;
  }
  if (typeof document === "undefined") return;

  // ------------------------------------------------------------------
  // Worker RPC
  // ------------------------------------------------------------------

  const GZIP_BYTES = 387887;
  let worker = null;
  let nextId = 1;
  const pending = new Map();

  function startWorker() {
    try {
      worker = new Worker("/wasm-worker.js");
    } catch (err) {
      return Promise.reject(err);
    }
    worker.onmessage = (ev) => {
      const msg = ev.data || {};
      const p = pending.get(msg.id);
      if (!p) return;
      pending.delete(msg.id);
      p.resolve(msg);
    };
    worker.onerror = (ev) => {
      const error = ev && ev.message ? ev.message : "worker failed to load";
      for (const p of pending.values()) p.resolve({ ok: false, error });
      pending.clear();
    };
    return rpc("init");
  }

  function rpc(op, payload) {
    if (!worker) return Promise.resolve({ ok: false, error: "WASM worker is not running" });
    const id = nextId++;
    return new Promise((resolve) => {
      pending.set(id, { resolve });
      worker.postMessage({ id, op, payload: payload || {} });
    });
  }

  // ------------------------------------------------------------------
  // Small helpers
  // ------------------------------------------------------------------

  const $ = (sel, root) => (root || document).querySelector(sel);
  const $$ = (sel, root) => [...(root || document).querySelectorAll(sel)];
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  function esc(text) {
    return String(text)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function fmtInt(n) {
    return Number(n).toLocaleString("en-US");
  }

  function fmtMs(ms) {
    if (ms < 0.01) return `${(ms * 1000).toFixed(1)} µs`;
    if (ms < 10) return `${ms.toFixed(2)} ms`;
    return `${ms.toFixed(1)} ms`;
  }

  function fmtBytes(n) {
    if (n < 1024) return `${fmtInt(n)} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KiB`;
    return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
  }

  function debounce(fn, ms) {
    let t = 0;
    return (...args) => {
      clearTimeout(t);
      t = setTimeout(() => fn(...args), ms);
    };
  }

  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function copyText(btn, text) {
    if (!navigator.clipboard) return;
    navigator.clipboard.writeText(text).then(() => {
      const prev = btn.textContent;
      btn.textContent = "Copied";
      setTimeout(() => { btn.textContent = prev; }, 1300);
    }).catch(() => {});
  }

  // Apply compiler edits. Offsets are UTF-8 byte offsets into the module source.
  function applyEdits(source, edits) {
    let bytes = encoder.encode(source);
    const sorted = [...edits].sort((a, b) => b.start - a.start);
    for (const e of sorted) {
      const ins = encoder.encode(e.new_text);
      const next = new Uint8Array(bytes.length - (e.end - e.start) + ins.length);
      next.set(bytes.subarray(0, e.start), 0);
      next.set(ins, e.start);
      next.set(bytes.subarray(e.end), e.start + ins.length);
      bytes = next;
    }
    return decoder.decode(bytes);
  }

  // Colorize rustc-style rendered diagnostics and traps.
  function colorizeRendered(text) {
    return String(text).split("\n").map((line) => {
      const e = esc(line);
      if (/^(error|trap)\b/.test(line)) return `<span class="tok-err">${e}</span>`;
      if (/^warning\b/.test(line)) return `<span class="tok-num">${e}</span>`;
      if (/^\s*= fix/.test(line)) return `<span class="tok-ok">${e}</span>`;
      if (/^\s*= help/.test(line)) return `<span class="tok-ty">${e}</span>`;
      if (/^\s*(-->|at )/.test(line)) return `<span class="tok-dim">${e}</span>`;
      if (/^\s*\|\s*[\^\s-]+[^|]*$/.test(line) && /[\^-]/.test(line)) {
        return e.replace(/(\^+[^]*)/, '<span class="tok-err">$1</span>').replace(/(-{2,}[^]*)/, '<span class="tok-ty">$1</span>');
      }
      return e;
    }).join("\n");
  }

  function colorizeDiff(text) {
    return String(text).split("\n").map((line) => {
      const e = esc(line);
      if (line.startsWith("~ ")) return `<span class="tok-kw">${e}</span>`;
      if (line.startsWith("+ ")) return `<span class="tok-ok">${e}</span>`;
      if (line.startsWith("- ")) return `<span class="tok-err">${e}</span>`;
      if (line.startsWith("---") || line.startsWith("+++")) return `<span class="tok-dim">${e}</span>`;
      return e;
    }).join("\n");
  }

  // ------------------------------------------------------------------
  // Syntax highlighting for the editor overlay
  // ------------------------------------------------------------------

  const KEYWORDS = new Set([
    "import", "pub", "const", "record", "enum", "fn", "extern", "let", "mut", "if", "else",
    "match", "for", "in", "while", "break", "continue", "return", "true", "false", "test", "mock",
  ]);
  const TOKEN_RE = /(\/\/.*$)|(f?"(?:[^"\\]|\\.)*"?)|(\b0[xX][0-9A-Fa-f_]+\b|\b0[bB][01_]+\b|\b0[oO][0-7_]+\b|\b\d[\d_]*(?:\.\d+)?\b)|([A-Za-z_][A-Za-z0-9_]*)|(\s+)|([^\sA-Za-z0-9_"/]+|\/)/g;

  function highlightLine(line) {
    let out = "";
    let m;
    TOKEN_RE.lastIndex = 0;
    while ((m = TOKEN_RE.exec(line)) !== null) {
      if (m[0] === "") { TOKEN_RE.lastIndex++; continue; }
      const [tok, cm, str, num, ident] = m;
      if (cm) out += `<span class="tok-cm">${esc(tok)}</span>`;
      else if (str) out += `<span class="tok-str">${esc(tok)}</span>`;
      else if (num) out += `<span class="tok-num">${esc(tok)}</span>`;
      else if (ident) {
        const rest = line.slice(TOKEN_RE.lastIndex);
        if (KEYWORDS.has(ident)) out += `<span class="tok-kw">${ident}</span>`;
        else if (/^[A-Z]/.test(ident)) out += `<span class="tok-ty">${ident}</span>`;
        else if (/^\s*\(/.test(rest)) out += `<span class="tok-fn">${ident}</span>`;
        else out += ident;
      } else out += esc(tok);
    }
    return out;
  }

  // ------------------------------------------------------------------
  // Editor (textarea over a highlighted <pre>)
  // ------------------------------------------------------------------

  const editor = {
    input: $("#pg-input"),
    hl: $("#pg-hl"),
    gutter: $("#pg-gutter"),
    errLines: new Set(),
    onChange: null,
    get value() { return this.input.value; },
    set(value) {
      this.input.value = value;
      this.render();
    },
    markErrors(lines) {
      this.errLines = new Set(lines);
      this.render();
    },
    render() {
      const lines = this.input.value.split("\n");
      this.hl.innerHTML = lines.map((l, i) => {
        const cls = this.errLines.has(i + 1) ? "ln ln-err" : "ln";
        return `<span class="${cls}">${highlightLine(l) || " "}</span>`;
      }).join("\n") + "\n";
      this.gutter.innerHTML = lines.map((_, i) => {
        const cls = this.errLines.has(i + 1) ? " class=\"g-err\"" : "";
        return `<span${cls}>${i + 1}</span>`;
      }).join("\n");
    },
  };

  editor.input.addEventListener("input", () => {
    editor.render();
    if (editor.onChange) editor.onChange();
  });
  editor.input.addEventListener("keydown", (ev) => {
    if (ev.key === "Tab" && !ev.shiftKey && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
      ev.preventDefault();
      const el = editor.input;
      const { selectionStart: s, selectionEnd: e } = el;
      el.value = el.value.slice(0, s) + "    " + el.value.slice(e);
      el.selectionStart = el.selectionEnd = s + 4;
      el.dispatchEvent(new Event("input"));
    }
  });

  // ------------------------------------------------------------------
  // Lab state and switching
  // ------------------------------------------------------------------

  const LAB_ORDER = ["break-it", "config", "stepper", "capabilities", "tests"];
  const state = {
    lab: "break-it",
    sources: Object.fromEntries(LAB_ORDER.map((k) => [k, PRESETS[k].source])),
    ready: false,
  };
  const labs = {};

  function preset() { return PRESETS[state.lab]; }
  function currentSources() { return HELPERS.sourcesFor(preset(), editor.value); }

  function renderLibs() {
    const libs = preset().libs;
    const names = Object.keys(libs);
    const box = $("#pg-libs");
    if (!names.length) {
      box.hidden = true;
      return;
    }
    box.hidden = false;
    $("#pg-libs-summary").textContent = `Host interface: ${names.map((n) => `${n}.mr`).join(", ")} (read only)`;
    $("#pg-libs-code").innerHTML = names.map((n) => libs[n].split("\n").map(highlightLine).join("\n")).join("\n");
  }

  const toolbarMsg = $("#pg-toolbar-msg");

  function selectLab(key, fromHash) {
    if (!PRESETS[key]) return;
    if (state.lab !== key) state.sources[state.lab] = editor.value;
    const leaving = labs[state.lab];
    if (leaving && leaving.leave && state.lab !== key) leaving.leave();
    state.lab = key;
    $$("[data-lab]").forEach((b) => {
      const active = b.dataset.lab === key;
      b.classList.toggle("active", active);
      b.setAttribute("aria-selected", String(active));
      b.tabIndex = active ? 0 : -1;
    });
    $$("[data-lab-panel]").forEach((p) => { p.hidden = p.dataset.labPanel !== key; });
    $$("[data-lab-extra]").forEach((p) => { p.hidden = p.dataset.labExtra !== key; });
    $("#pg-file").textContent = preset().file;
    toolbarMsg.textContent = "";
    $("#pg-blurb").textContent = preset().blurb;
    editor.errLines = new Set();
    editor.set(state.sources[key]);
    editor.onChange = labs[key] && labs[key].onChange ? labs[key].onChange : null;
    renderLibs();
    if (!fromHash && location.hash !== `#${key}`) history.replaceState(null, "", `#${key}`);
    if (state.ready && labs[key] && labs[key].enter) labs[key].enter();
  }

  $$("[data-lab]").forEach((btn, i, all) => {
    btn.addEventListener("click", () => selectLab(btn.dataset.lab, false));
    btn.addEventListener("keydown", (ev) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[ev.key];
      if (!step) return;
      ev.preventDefault();
      const next = all[(i + step + all.length) % all.length];
      selectLab(next.dataset.lab, false);
      next.focus();
    });
  });

  // Toolbar
  function flash(text, kind) {
    toolbarMsg.textContent = text;
    toolbarMsg.className = `pg-toolbar-msg ${kind || ""}`;
    clearTimeout(flash.t);
    flash.t = setTimeout(() => { toolbarMsg.textContent = ""; }, 3200);
  }

  $("#pg-format").addEventListener("click", async () => {
    const res = await rpc("format", { source: editor.value });
    if (res.ok) {
      if (res.source === editor.value) flash("Already formatted", "ok");
      else {
        editor.set(res.source);
        if (editor.onChange) editor.onChange();
        flash("Formatted with morrow fmt", "ok");
      }
    } else {
      flash("Format needs a file that parses", "err");
    }
  });
  $("#pg-reset").addEventListener("click", () => {
    editor.set(preset().source);
    if (labs[state.lab] && labs[state.lab].reset) labs[state.lab].reset();
    if (editor.onChange) editor.onChange();
    flash("Preset restored", "ok");
  });
  $("#pg-copy").addEventListener("click", (ev) => copyText(ev.currentTarget, editor.value));

  // ------------------------------------------------------------------
  // Lab 1: Break It
  // ------------------------------------------------------------------

  labs["break-it"] = (() => {
    const summary = $("#bi-summary");
    const list = $("#bi-diags");
    const out = $("#bi-rendered");
    const fixBtn = $("#bi-fix");
    let seq = 0;

    async function check() {
      const mine = ++seq;
      const res = await rpc("check", { root: "main", sources: currentSources() });
      if (mine !== seq || state.lab !== "break-it") return;
      const diags = (res.diagnostics || []).filter((d) => !d.module || d.module === "main");
      editor.markErrors(diags.filter((d) => d.severity === "error").map((d) => d.line));
      const machine = (res.fixes || []).filter((f) => f.applicability === "machine_applicable").length;
      fixBtn.disabled = machine === 0;
      fixBtn.textContent = machine ? `Apply Quick Fix (${machine})` : "Apply Quick Fix";
      if (res.ok) {
        const exp = (res.schema_json && res.schema_json.exports) || [];
        summary.innerHTML = `<span class="pg-badge ok">Compiles clean</span><span class="pg-meta">0 diagnostics in ${fmtMs(res.elapsedMs || 0)}</span>`;
        list.innerHTML = exp.map((x) => `<li class="diag ok"><span class="diag-code">export</span><code>${esc(x.name)}(${esc(x.params.join(", "))}) -&gt; ${esc(x.return)}</code>${capPills(x.may_call)}</li>`).join("");
        out.innerHTML = `<span class="tok-ok">$ morrow check complete.mr</span>\n<span class="tok-ok">ok</span>: no diagnostics. The plugin type-checks against the zdeck host interface.`;
        return;
      }
      if (!res.diagnostics) {
        summary.innerHTML = `<span class="pg-badge err">Error</span>`;
        list.innerHTML = "";
        out.textContent = res.error || "unknown error";
        return;
      }
      const errs = diags.filter((d) => d.severity === "error").length;
      summary.innerHTML = `<span class="pg-badge err">${errs} error${errs === 1 ? "" : "s"}</span><span class="pg-meta">caught before load in ${fmtMs(res.elapsedMs || 0)}</span>`;
      list.innerHTML = diags.map((d, i) => {
        const fix = (d.fixes || [])[0];
        const btn = fix ? `<button class="mini-btn" type="button" data-fix="${i}">${fix.applicability === "machine_applicable" ? "Fix" : "Apply suggestion"}: ${esc(fix.title)}</button>` : "";
        return `<li class="diag"><span class="diag-code">${esc(d.code)}</span><span class="diag-msg">${esc(d.message)}</span><span class="diag-loc">line ${d.line}:${d.col}</span>${btn}</li>`;
      }).join("");
      $$("[data-fix]", list).forEach((b) => {
        b.addEventListener("click", () => {
          const d = diags[Number(b.dataset.fix)];
          const edits = d.fixes[0].edits.filter((e) => e.module === "main");
          editor.set(applyEdits(editor.value, edits));
          check();
        });
      });
      out.innerHTML = `<span class="tok-dim">$ morrow check complete.mr</span>\n${colorizeRendered(res.rendered)}`;
    }

    fixBtn.addEventListener("click", async () => {
      const res = await rpc("apply_fixes", { root: "main", sources: currentSources() });
      if (res.ok && res.applied > 0) {
        editor.set(res.source);
        flash(`morrow fix applied ${res.applied} machine-applicable fix${res.applied === 1 ? "" : "es"}`, "ok");
      }
      check();
    });

    const debounced = debounce(check, 200);
    return { enter: check, onChange: debounced };
  })();

  function capPills(mayCall) {
    if (!mayCall || !mayCall.length) return `<span class="cap-pill pure">PURE</span>`;
    return `<span class="cap-label">may call:</span>${mayCall.map((c) => `<span class="cap-pill">${esc(c)}</span>`).join("")}`;
  }

  // ------------------------------------------------------------------
  // Lab 2: Config Studio
  // ------------------------------------------------------------------

  labs.config = (() => {
    const outPre = $("#cfg-out");
    const status = $("#cfg-status");
    const shaEl = $("#cfg-sha");
    const fuelEl = $("#cfg-fuel");
    const memEl = $("#cfg-mem");
    const timeEl = $("#cfg-time");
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
        diffPre.innerHTML = `<span class="tok-dim">Set a baseline, then edit the config to see a semantic diff.</span>`;
        return;
      }
      const res = await rpc("config_diff", { old_json: baseline, new_json: last.json });
      if (!res.ok) {
        diffPre.textContent = res.error || "diff failed";
        return;
      }
      if (res.diff.identical) {
        diffPre.innerHTML = `<span class="tok-ok">identical</span> to baseline <span class="tok-dim">sha256:${esc(res.diff.new_sha256)}</span>\n<span class="tok-dim">Try a tweak button above, or change a value in the editor.</span>`;
      } else {
        diffPre.innerHTML = colorizeDiff(res.rendered);
      }
    }

    async function evaluate() {
      const mine = ++seq;
      const res = await rpc("config_eval", { root: "main", sources: currentSources() });
      if (mine !== seq || state.lab !== "config") return;
      if (res.ok) {
        last = res;
        if (!baseline) {
          baseline = res.json;
          baseLabel.textContent = `Baseline: preset (sha256 ${res.sha256.slice(0, 12)})`;
        }
        editor.markErrors([]);
        status.innerHTML = `<span class="pg-badge ok">Evaluated</span><span class="pg-meta">pure, no host calls</span>`;
        shaEl.textContent = res.sha256;
        shaEl.title = `Canonical SHA-256: ${res.sha256}`;
        fuelEl.textContent = fmtInt(res.fuel_used);
        memEl.textContent = fmtBytes(res.mem_peak);
        timeEl.textContent = fmtMs(res.elapsedMs || 0);
        outPre.classList.remove("is-error");
        show();
        diff();
        return;
      }
      last = null;
      const diags = res.diagnostics || [];
      editor.markErrors(diags.filter((d) => d.module === "main").map((d) => d.line));
      status.innerHTML = `<span class="pg-badge err">${res.trap ? "Trapped" : "Rejected"}</span><span class="pg-meta">no output was produced</span>`;
      outPre.classList.add("is-error");
      outPre.innerHTML = colorizeRendered(res.rendered || res.error || "evaluation failed");
      diffPre.innerHTML = `<span class="tok-dim">Fix the config to compare it with the baseline.</span>`;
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
        const next = HELPERS.tweakConfig(editor.value, field, value);
        if (next === null) {
          flash(`Could not find \`${field}\` in the editor`, "err");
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
  })();

  // ------------------------------------------------------------------
  // Lab 3: Fuel Stepper
  // ------------------------------------------------------------------

  labs.stepper = (() => {
    const fuelInput = $("#st-fuel");
    const sliceSel = $("#st-slice");
    const memSel = $("#st-mem");
    const btnStart = $("#st-start");
    const btnStep = $("#st-step");
    const btnRun = $("#st-run");
    const btnCancel = $("#st-cancel");
    const btnLoop = $("#st-loop");
    const fuelBar = $("#st-fuel-bar");
    const fuelText = $("#st-fuel-text");
    const memBar = $("#st-mem-bar");
    const memText = $("#st-mem-text");
    const sliceText = $("#st-slices");
    const stateEl = $("#st-state");
    const log = $("#st-log");
    const trapPre = $("#st-trap");
    let handle = null;
    let session = null;
    let budget = 2000;
    let memLimit = 4096;
    let slices = 0;
    let running = false;

    function setButtons() {
      btnStart.disabled = running;
      btnStep.disabled = !session || running;
      btnRun.disabled = !session || running;
      btnCancel.disabled = !session;
      btnLoop.textContent = editor.value.includes(STEP_LOOP_LINE) ? "Remove while true {}" : "Inject while true {}";
    }

    function meters(fuelUsed, memPeak) {
      const fp = Math.min(100, (fuelUsed / budget) * 100);
      fuelBar.style.width = `${fp.toFixed(2)}%`;
      fuelBar.classList.toggle("hot", fp >= 100);
      fuelText.textContent = `${fmtInt(fuelUsed)} / ${fmtInt(budget)} fuel`;
      const mp = Math.min(100, (memPeak / memLimit) * 100);
      memBar.style.width = `${mp.toFixed(2)}%`;
      memText.textContent = `${fmtInt(memPeak)} B peak / ${fmtBytes(memLimit)}`;
      sliceText.textContent = String(slices);
    }

    function setState(label, kind) {
      stateEl.textContent = label;
      stateEl.className = `pg-badge ${kind || ""}`;
    }

    function addLog(html, kind) {
      const li = document.createElement("li");
      if (kind) li.className = kind;
      li.innerHTML = html;
      log.appendChild(li);
      log.scrollTop = log.scrollHeight;
    }

    async function release() {
      if (session !== null) await rpc("cancel", { session });
      session = null;
    }

    async function start() {
      running = true;
      setButtons();
      await release();
      if (handle !== null) { rpc("drop", { handle }); handle = null; }
      budget = Math.max(1, Math.floor(Number(fuelInput.value) || 2000));
      memLimit = Number(memSel.value) || 4096;
      slices = 0;
      log.innerHTML = "";
      trapPre.hidden = true;
      meters(0, 0);
      const built = await rpc("compile", { root: "main", sources: currentSources() });
      if (!built.ok) {
        running = false;
        editor.markErrors((built.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line));
        setState("Compile error", "err");
        trapPre.hidden = false;
        trapPre.innerHTML = colorizeRendered(built.rendered || built.error || "compile failed");
        setButtons();
        return;
      }
      editor.markErrors([]);
      handle = built.handle;
      const started = await rpc("start", { handle, export: "main", fuel: budget, memory: memLimit, depth: 64, defer_all: false });
      running = false;
      if (!started.ok || started.trap) {
        setState("Trapped at start", "err");
        trapPre.hidden = false;
        trapPre.innerHTML = colorizeRendered(started.rendered || started.error || "could not start");
        setButtons();
        return;
      }
      session = started.session;
      setState("Paused", "warn");
      addLog(`<span class="tok-ty">start</span> main() with fuel=${fmtInt(budget)}, memory=${fmtBytes(memLimit)} <span class="tok-dim">(${built.bytecode_bytes} B bytecode)</span>`);
      setButtons();
    }

    async function step() {
      if (session === null) return null;
      const slice = Number(sliceSel.value) || 100;
      const res = await rpc("step", { session, slice_fuel: slice });
      if (!res.ok) {
        addLog(`<span class="tok-err">error</span> ${esc(res.error)}`, "err");
        session = null;
        setState("Error", "err");
        return res;
      }
      slices++;
      meters(res.fuel_used, res.mem_peak);
      if (res.state === "yielded") {
        addLog(`<span class="tok-kw">Yielded</span> slice #${slices} <span class="tok-dim">fuel ${fmtInt(res.fuel_used)}/${fmtInt(budget)}, peak ${fmtInt(res.mem_peak)} B</span>`);
        setState("Paused", "warn");
      } else if (res.state === "done") {
        session = null;
        addLog(`<span class="tok-ok">Done</span> after ${slices} slice${slices === 1 ? "" : "s"}: <code>${esc(res.value_canonical)}</code> <span class="tok-dim">fuel ${fmtInt(res.fuel_used)}, peak ${fmtInt(res.mem_peak)} B</span>`, "ok");
        setState("Done", "ok");
      } else if (res.state === "trap") {
        session = null;
        addLog(`<span class="tok-err">Trap ${esc(res.trap.trap)}</span> at exactly ${fmtInt(res.fuel_used)} fuel <span class="tok-dim">(same input, same trap, every run)</span>`, "err");
        setState(res.trap.trap, "err");
        trapPre.hidden = false;
        trapPre.innerHTML = colorizeRendered(res.rendered);
      } else {
        session = null;
        addLog(`<span class="tok-ty">${esc(res.state)}</span>`);
      }
      return res;
    }

    async function runToEnd() {
      running = true;
      setButtons();
      setState("Running", "warn");
      while (session !== null && running) {
        const res = await step();
        if (!res || !res.ok || res.state !== "yielded") break;
        await sleep(Number(sliceSel.value) >= 500 ? 60 : 24);
      }
      running = false;
      setButtons();
    }

    btnStart.addEventListener("click", start);
    btnStep.addEventListener("click", async () => { running = true; setButtons(); await step(); running = false; setButtons(); });
    btnRun.addEventListener("click", runToEnd);
    btnCancel.addEventListener("click", async () => {
      const wasRunning = running;
      running = false;
      if (session !== null) {
        await release();
        addLog(`<span class="tok-num">Cancelled</span> by the host${wasRunning ? " mid-run" : ""} after ${slices} slice${slices === 1 ? "" : "s"}. The VM is reusable.`, "warn");
        setState("Cancelled", "warn");
      }
      setButtons();
    });
    btnLoop.addEventListener("click", () => {
      const next = HELPERS.toggleLoop(editor.value);
      if (next === null) {
        flash("Add the loop inside `pub fn main() -> String {` yourself", "err");
        return;
      }
      editor.set(next);
      setButtons();
      start();
    });

    return {
      enter() { setButtons(); if (!log.children.length) start(); },
      onChange: debounce(setButtons, 120),
      leave() { running = false; },
      reset() { log.innerHTML = ""; },
    };
  })();

  // ------------------------------------------------------------------
  // Lab 4: Capability Audit
  // ------------------------------------------------------------------

  labs.capabilities = (() => {
    const exportsBox = $("#cap-exports");
    const meta = $("#cap-meta");
    const toggle = $("#cap-toggle");
    const exportSel = $("#cap-export");
    const argsInput = $("#cap-args");
    const runBtn = $("#cap-run");
    const log = $("#cap-log");
    const ask = $("#cap-ask");
    const askTitle = $("#cap-ask-title");
    const reply = $("#cap-reply");
    let handle = null;
    let session = null;
    let seq = 0;

    function setToggle() {
      const hasNet = editor.value.includes(CAP_NET_LINE);
      toggle.textContent = hasNet ? "Remove host.net_fetch call" : "Add host.net_fetch call";
      toggle.classList.toggle("on", hasNet);
    }

    async function audit() {
      const mine = ++seq;
      setToggle();
      const res = await rpc("compile", { root: "main", sources: currentSources() });
      if (mine !== seq || state.lab !== "capabilities") {
        if (res.ok) rpc("drop", { handle: res.handle });
        return;
      }
      if (!res.ok) {
        editor.markErrors((res.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line));
        meta.innerHTML = `<span class="pg-badge err">Does not compile</span>`;
        exportsBox.innerHTML = `<pre class="pg-pre is-error">${colorizeRendered(res.rendered || res.error || "")}</pre>`;
        return;
      }
      editor.markErrors([]);
      if (handle !== null) rpc("drop", { handle });
      handle = res.handle;
      const exps = res.schema.exports;
      meta.innerHTML = `<span class="pg-badge ok">Audited statically</span><span class="pg-meta">0 instructions executed &middot; ${fmtInt(res.bytecode_bytes)} B bytecode &middot; sha256 <code>${esc(res.sha256.slice(0, 16))}</code></span>`;
      exportsBox.innerHTML = exps.map((x) => `
        <div class="cap-row ${x.may_call.length ? "" : "is-pure"}">
          <code class="cap-sig">${esc(x.name)}(${esc(x.params.join(", "))}) -&gt; ${esc(x.return)}</code>
          <div class="cap-pills">${capPills(x.may_call)}</div>
        </div>`).join("");
      const prev = exportSel.value;
      exportSel.innerHTML = exps.map((x) => `<option value="${esc(x.name)}">${esc(x.name)}</option>`).join("");
      if (exps.some((x) => x.name === prev)) exportSel.value = prev;
      else syncArgs();
    }

    function syncArgs() {
      const args = PRESETS.capabilities.args[exportSel.value];
      argsInput.value = args || "[]";
    }

    function addLog(html, kind) {
      const li = document.createElement("li");
      if (kind) li.className = kind;
      li.innerHTML = html;
      log.appendChild(li);
    }

    async function pump() {
      while (session !== null) {
        const res = await rpc("step", { session, slice_fuel: 1000 });
        if (!res.ok) {
          addLog(`<span class="tok-err">error</span> ${esc(res.error)}`, "err");
          session = null;
          break;
        }
        if (res.state === "yielded") continue;
        if (res.state === "host_call") {
          const args = (res.args_json || []).map((a) => JSON.stringify(a)).join(", ");
          addLog(`<span class="tok-kw">Step::HostCall</span> <code>${esc(res.extern_name)}(${esc(args)})</code> <span class="tok-dim">VM paused at fuel ${fmtInt(res.fuel_used)}</span>`, "warn");
          askTitle.innerHTML = `The plugin wants <code>${esc(res.extern_name)}(${esc(args)})</code>`;
          reply.value = PRESETS.capabilities.replies[res.extern_name] || "null";
          ask.hidden = false;
          return;
        }
        session = null;
        if (res.state === "done") {
          addLog(`<span class="tok-ok">Done</span> <code>${esc(res.value_canonical)}</code> <span class="tok-dim">fuel ${fmtInt(res.fuel_used)}, peak ${fmtInt(res.mem_peak)} B</span>`, "ok");
        } else if (res.state === "trap") {
          addLog(`<span class="tok-err">Trap ${esc(res.trap.trap)}</span><pre class="pg-pre is-error">${colorizeRendered(res.rendered)}</pre>`, "err");
        }
      }
      ask.hidden = true;
      runBtn.disabled = false;
    }

    async function run() {
      if (handle === null) await audit();
      if (handle === null) return;
      if (session !== null) await rpc("cancel", { session });
      log.innerHTML = "";
      ask.hidden = true;
      let args;
      try {
        args = JSON.parse(argsInput.value || "[]");
      } catch {
        addLog(`<span class="tok-err">args must be a JSON array</span>`, "err");
        return;
      }
      const res = await rpc("start", { handle, export: exportSel.value, args_json: args, fuel: 100000, memory: 1048576, depth: 64, defer_all: true });
      if (!res.ok || res.trap) {
        addLog(`<span class="tok-err">${esc(res.error || res.trap.trap)}</span>${res.rendered ? `<pre class="pg-pre is-error">${colorizeRendered(res.rendered)}</pre>` : ""}`, "err");
        return;
      }
      session = res.session;
      runBtn.disabled = true;
      addLog(`<span class="tok-ty">start</span> <code>${esc(exportSel.value)}(${esc(args.map((a) => JSON.stringify(a)).join(", "))})</code> with every host call deferred`);
      pump();
    }

    toggle.addEventListener("click", () => {
      const next = HELPERS.toggleNetFetch(editor.value);
      if (next === null) {
        flash("Edit the `let status = ...` line in label() yourself", "err");
        return;
      }
      editor.set(next);
      audit();
    });
    exportSel.addEventListener("change", syncArgs);
    runBtn.addEventListener("click", run);
    $("#cap-allow").addEventListener("click", async () => {
      if (session === null) return;
      ask.hidden = true;
      const res = await rpc("provide", { session, value_json: reply.value });
      if (!res.ok) {
        addLog(`<span class="tok-err">reply rejected</span> ${esc(res.error)}`, "err");
        ask.hidden = false;
        return;
      }
      addLog(`<span class="tok-ok">Allowed</span> host replied <code>${esc(reply.value)}</code>`, "ok");
      if (res.trap) {
        session = null;
        runBtn.disabled = false;
        addLog(`<span class="tok-err">Trap ${esc(res.trap.trap)}</span>`, "err");
        return;
      }
      pump();
    });
    $("#cap-deny").addEventListener("click", async () => {
      if (session === null) return;
      ask.hidden = true;
      const res = await rpc("provide", { session, error: "denied by host policy" });
      addLog(`<span class="tok-err">Denied</span> host returned <code>HostError("denied by host policy")</code>`, "err");
      session = null;
      runBtn.disabled = false;
      if (res.trap) addLog(`<pre class="pg-pre is-error">${colorizeRendered(res.rendered)}</pre>`, "err");
    });

    return {
      enter: audit,
      onChange: debounce(audit, 250),
      leave() {
        if (session !== null) rpc("cancel", { session });
        session = null;
        ask.hidden = true;
        runBtn.disabled = false;
      },
    };
  })();

  // ------------------------------------------------------------------
  // Lab 5: Tests + Mocks
  // ------------------------------------------------------------------

  labs.tests = (() => {
    const summary = $("#ts-summary");
    const table = $("#ts-results");
    const runBtn = $("#ts-run");

    async function run() {
      runBtn.disabled = true;
      const res = await rpc("run_tests", { root: "main", sources: currentSources(), fuel: 100000, memory: 1048576 });
      runBtn.disabled = false;
      if (!res.ok) {
        editor.markErrors((res.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line));
        summary.innerHTML = `<span class="pg-badge err">Does not compile</span>`;
        table.innerHTML = `<pre class="pg-pre is-error">${colorizeRendered(res.rendered || res.error || "")}</pre>`;
        return;
      }
      editor.markErrors([]);
      const kind = res.failed ? "err" : "ok";
      summary.innerHTML = `<span class="pg-badge ${kind}">${res.passed} passed; ${res.failed} failed</span><span class="pg-meta">each test ran in a fresh sandbox, ${fmtMs(res.elapsedMs || 0)} total</span>`;
      table.innerHTML = `<table class="ts-table"><thead><tr><th></th><th>test</th><th>fuel</th><th>peak memory</th></tr></thead><tbody>${
        res.tests.map((t) => `<tr class="${t.ok ? "" : "fail"}">
          <td>${t.ok ? '<span class="tok-ok">&#10003;</span>' : '<span class="tok-err">&#10007;</span>'}</td>
          <td>${esc(t.name)}${t.ok || !t.error ? "" : `<pre class="pg-pre is-error">${colorizeRendered(t.error.rendered || t.error.message || t.error.trap)}</pre>`}</td>
          <td>${fmtInt(t.fuel_used)}</td>
          <td>${fmtInt(t.mem_peak)} B</td>
        </tr>`).join("")
      }</tbody></table>`;
    }

    runBtn.addEventListener("click", run);
    return { enter: run, onChange: null };
  })();

  // ------------------------------------------------------------------
  // Status bar and benchmark
  // ------------------------------------------------------------------

  const statusEl = $("#wasm-status");
  const benchBtn = $("#wasm-bench");
  const benchOut = $("#wasm-bench-out");

  function statusPill(text, kind, title) {
    return `<span class="ws-pill ${kind || ""}"${title ? ` title="${esc(title)}"` : ""}>${text}</span>`;
  }

  benchBtn.addEventListener("click", async () => {
    benchBtn.disabled = true;
    benchOut.textContent = "Creating 1,000 fresh sandboxes...";
    const res = await rpc("bench_sandboxes", { count: 1000 });
    benchBtn.disabled = false;
    if (!res.ok) {
      benchOut.textContent = res.error || "benchmark failed";
      return;
    }
    const ms = res.elapsedMs || 0;
    const per = (ms * 1000) / res.count;
    benchOut.innerHTML = `<strong>${fmtInt(res.count)}</strong> fresh VMs created and executed in <strong>${fmtMs(ms)}</strong> (${per.toFixed(2)} µs per sandbox, ${fmtInt(res.total_fuel)} fuel total) in your browser.`;
  });

  const initialHash = location.hash.replace("#", "");
  selectLab(PRESETS[initialHash] ? initialHash : "break-it", true);
  if (window.MorrowHighlight) {
    document.querySelectorAll(".vs-card pre[data-lang]").forEach((pre) => {
      const lang = pre.dataset.lang || "text";
      pre.innerHTML = window.MorrowHighlight.highlight(pre.textContent || "", lang);
    });
  }
  window.addEventListener("hashchange", () => {
    const key = location.hash.replace("#", "");
    if (PRESETS[key] && key !== state.lab) selectLab(key, true);
  });

  startWorker().then((info) => {
    if (!info.ok) throw new Error(info.error || "init failed");
    state.ready = true;
    statusEl.innerHTML = [
      statusPill(`<span class="ws-dot"></span>WASM ready in ${fmtMs(info.elapsedMs || 0)}`, "ok"),
      statusPill(`<strong>${info.importsCount}</strong> host imports`, "", "WebAssembly.Module.imports(module).length === 0, checked in your browser"),
      statusPill(`~${Math.round(GZIP_BYTES / 1024)} KiB gzipped`, "", `${fmtInt(info.wasmBytes)} bytes raw (${fmtBytes(info.wasmBytes)})`),
      statusPill(`Morrow v${esc(info.version)}`, "amber"),
      statusPill(`${info.stdModules.length} stdlib modules`, "", info.stdModules.join(", ")),
    ].join("");
    benchBtn.disabled = false;
    if (labs[state.lab].enter) labs[state.lab].enter();
  }).catch((err) => {
    statusEl.innerHTML = statusPill(`<span class="ws-dot"></span>WASM failed to load: ${esc(String(err && err.message ? err.message : err))}`, "err");
  });
})();
