// Morrow Replay panel: a webview over the active `morrow` debug session.
//
// The panel talks to `morrow dap` through `session.customRequest`:
// `morrow/timelines` and `morrow/calls` to show every timeline and its host
// calls, `morrow/seek` plus the standard stepping requests to scrub a timeline,
// `morrow/fork` and `morrow/provide` to answer a host call differently,
// `morrow/compare` for a side-by-side diff, and `morrow/saveTest` to turn a
// timeline into a regression test. It never runs a live host.

import * as path from "path";
import * as vscode from "vscode";

const DEBUG_TYPE = "morrow";

/** A message the webview sends to the extension. */
type FromWebview =
  | { kind: "ready" }
  | { kind: "request"; id: number; command: string; args: Record<string, unknown> }
  | { kind: "createTest"; timelineId: number; testName: string };

interface SaveTestBody {
  testName: string;
  source: string;
  fileText: string;
  usesCallOrdinals: boolean;
  warnings: string[];
}

export class ReplayPanel {
  private static current: ReplayPanel | undefined;

  private readonly panel: vscode.WebviewPanel;
  private readonly disposables: vscode.Disposable[] = [];
  private session: vscode.DebugSession | undefined;

  /** Open the panel (or reveal it) on the active `morrow` debug session. */
  static show(extensionUri: vscode.Uri): void {
    if (ReplayPanel.current) {
      ReplayPanel.current.panel.reveal(vscode.ViewColumn.Beside);
      ReplayPanel.current.attach(morrowSession(vscode.debug.activeDebugSession));
      return;
    }
    const panel = vscode.window.createWebviewPanel(
      "morrowReplay",
      "Morrow Replay",
      vscode.ViewColumn.Beside,
      { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [extensionUri] },
    );
    ReplayPanel.current = new ReplayPanel(panel);
    if (!ReplayPanel.current.session) {
      void vscode.window.showInformationMessage(
        "Morrow Replay: start a `morrow` debug session (Run and Debug, \"Morrow Replay (Time-Travel)\") to see its timelines.",
      );
    }
  }

  /** Forward a `stopped` or `thread` event of `session` so the panel can refresh. */
  static notify(session: vscode.DebugSession, event: string, body: unknown): void {
    const current = ReplayPanel.current;
    if (current && current.session?.id === session.id) {
      void current.panel.webview.postMessage({ kind: "event", event, body });
    }
  }

  private constructor(panel: vscode.WebviewPanel) {
    this.panel = panel;
    this.panel.webview.html = html(this.panel.webview);
    this.session = morrowSession(vscode.debug.activeDebugSession);
    this.disposables.push(
      this.panel.onDidDispose(() => this.dispose()),
      this.panel.webview.onDidReceiveMessage((message: FromWebview) => this.receive(message)),
      vscode.debug.onDidChangeActiveDebugSession((session) => {
        const next = morrowSession(session);
        if (next) {
          this.attach(next);
        }
      }),
      vscode.debug.onDidStartDebugSession((session) => {
        if (!this.session) {
          this.attach(morrowSession(session));
        }
      }),
      vscode.debug.onDidTerminateDebugSession((session) => {
        if (session.id === this.session?.id) {
          this.attach(undefined);
        }
      }),
    );
  }

  private attach(session: vscode.DebugSession | undefined): void {
    this.session = session;
    void this.panel.webview.postMessage({ kind: "session", name: session?.name ?? null });
  }

  private async receive(message: FromWebview): Promise<void> {
    switch (message.kind) {
      case "ready":
        this.attach(this.session ?? morrowSession(vscode.debug.activeDebugSession));
        return;
      case "request":
        await this.forward(message.id, message.command, message.args);
        return;
      case "createTest":
        await this.createTest(message.timelineId, message.testName);
        return;
    }
  }

  /** Run a DAP request for the webview and post back its body or error. */
  private async forward(id: number, command: string, args: Record<string, unknown>): Promise<void> {
    const session = this.session;
    if (!session) {
      await this.panel.webview.postMessage({
        kind: "response",
        id,
        ok: false,
        error: "No Morrow debug session is running.",
      });
      return;
    }
    try {
      const body: unknown = await session.customRequest(command, args);
      await this.panel.webview.postMessage({ kind: "response", id, ok: true, body });
    } catch (error) {
      await this.panel.webview.postMessage({ kind: "response", id, ok: false, error: errorText(error) });
    }
  }

  /** Generate a test for a timeline and append it to the program or open it in a new buffer. */
  private async createTest(timelineId: number, testName: string): Promise<void> {
    const session = this.session;
    if (!session) {
      await vscode.window.showWarningMessage("Morrow Replay: no Morrow debug session is running.");
      return;
    }
    let test: SaveTestBody;
    try {
      test = (await session.customRequest("morrow/saveTest", { timelineId, testName })) as SaveTestBody;
    } catch (error) {
      await vscode.window.showErrorMessage(`Morrow Replay: cannot create a test: ${errorText(error)}`);
      return;
    }
    const program = programPath(session);
    const append = program && program.endsWith(".mr") ? `Append to ${path.basename(program)}` : undefined;
    const choices = append ? [append, "Open in a new buffer"] : ["Open in a new buffer"];
    const choice = await vscode.window.showQuickPick(choices, {
      title: `Regression test "${test.testName}"`,
      placeHolder: "Where should the generated test go?",
    });
    if (!choice) {
      return;
    }
    if (choice === append && program) {
      const document = await vscode.workspace.openTextDocument(vscode.Uri.file(program));
      const end = document.lineAt(document.lineCount - 1).range.end;
      const separator = document.getText().trimEnd().length === 0 ? "" : "\n\n";
      const edit = new vscode.WorkspaceEdit();
      edit.insert(document.uri, end, `${separator}${test.source.trimEnd()}\n`);
      await vscode.workspace.applyEdit(edit);
      const editor = await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
      const last = document.lineAt(document.lineCount - 1).range.end;
      editor.revealRange(new vscode.Range(last, last));
    } else {
      const document = await vscode.workspace.openTextDocument({ language: DEBUG_TYPE, content: test.fileText });
      await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
    }
    for (const warning of test.warnings) {
      void vscode.window.showWarningMessage(`Morrow Replay test: ${warning}`);
    }
  }

  private dispose(): void {
    ReplayPanel.current = undefined;
    for (const disposable of this.disposables.splice(0)) {
      disposable.dispose();
    }
  }
}

function morrowSession(session: vscode.DebugSession | undefined): vscode.DebugSession | undefined {
  return session && session.type === DEBUG_TYPE ? session : undefined;
}

function programPath(session: vscode.DebugSession): string | undefined {
  const program: unknown = session.configuration.program;
  return typeof program === "string" && program.length > 0 ? program : undefined;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function nonce(): string {
  const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
  let text = "";
  for (let i = 0; i < 32; i++) {
    text += chars.charAt(Math.floor(Math.random() * chars.length));
  }
  return text;
}

function html(webview: vscode.Webview): string {
  const n = nonce();
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${webview.cspSource} 'nonce-${n}'; script-src 'nonce-${n}';">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>Morrow Replay</title>
<style nonce="${n}">${STYLE}</style>
</head>
<body>
<header>
  <h1>Morrow Replay</h1>
  <span id="session" class="muted">no session</span>
  <button id="refresh" class="secondary" title="Reload timelines and host calls">Refresh</button>
</header>
<p id="error" class="error" hidden></p>

<section>
  <h2>Timelines</h2>
  <div id="timelines" class="muted">Start a Morrow Replay debug session.</div>
</section>

<section id="scrub" hidden>
  <h2>Scrub <span id="scrub-title" class="muted"></span></h2>
  <div class="controls">
    <button data-step="reverseContinue" title="Run backward to the previous breakpoint">&#x23EE; Reverse</button>
    <button data-step="stepBack" title="Step back one line">&#x25C0; Back</button>
    <button data-step="next" title="Step over">Next &#x25B6;</button>
    <button data-step="continue" title="Run forward to the next breakpoint">Continue &#x23ED;</button>
  </div>
  <input id="slider" type="range" min="0" max="0" value="0" aria-label="Timeline step">
  <div id="ticks" class="ticks"></div>
  <div class="muted"><span id="step-label"></span></div>
</section>

<section id="calls-section" hidden>
  <h2>Host calls <span id="calls-title" class="muted"></span></h2>
  <div id="pending"></div>
  <table>
    <thead><tr><th>#</th><th>Step</th><th>Extern</th><th>Arguments</th><th>Reply</th><th>Source</th><th></th></tr></thead>
    <tbody id="calls"></tbody>
  </table>
</section>

<section id="compare-section" hidden>
  <h2>Compare</h2>
  <div class="controls">
    <select id="compare-a" aria-label="Timeline A"></select>
    <span>vs</span>
    <select id="compare-b" aria-label="Timeline B"></select>
    <button id="compare">Compare</button>
  </div>
  <div id="diff"></div>
</section>

<section id="test-section" hidden>
  <h2>Regression test</h2>
  <div class="controls">
    <input id="test-name" type="text" placeholder="test name (optional)" aria-label="Test name">
    <button id="create-test">Create Regression Test</button>
  </div>
  <p class="muted">Turns the selected finished timeline into a <code>test</code> block whose mocks replay its host calls.</p>
</section>

<dialog id="modal">
  <form id="modal-form" method="dialog">
    <h2 id="modal-title"></h2>
    <p id="modal-call" class="mono"></p>
    <div class="controls">
      <label><input type="radio" name="mode" value="json" checked> Reply value</label>
      <label><input type="radio" name="mode" value="error"> Host error</label>
    </div>
    <textarea id="modal-reply" rows="10" spellcheck="false" aria-label="Reply"></textarea>
    <p class="muted" id="modal-hint">Tagged transcript JSON, for example {"variant":{"type":"Result","name":"Ok","fields":[{"string":"hi"}]}}.</p>
    <div class="controls" id="label-row">
      <input id="modal-label" type="text" placeholder="timeline label (optional)" aria-label="Timeline label">
    </div>
    <div class="controls">
      <input id="modal-fuel" type="number" min="0" placeholder="host fuel (optional)" aria-label="Host fuel">
    </div>
    <p id="modal-error" class="error" hidden></p>
    <div class="controls end">
      <button id="modal-cancel" class="secondary" type="button">Cancel</button>
      <button id="modal-submit" type="submit">Fork</button>
    </div>
  </form>
</dialog>
<script nonce="${n}">${SCRIPT}</script>
</body>
</html>`;
}

const STYLE = `
body { font-family: var(--vscode-font-family); font-size: var(--vscode-font-size); color: var(--vscode-foreground); padding: 0 16px 24px; }
header { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
h1 { font-size: 1.3em; margin: 12px 0; }
h2 { font-size: 1.05em; margin: 18px 0 8px; }
.muted { color: var(--vscode-descriptionForeground); }
.error { color: var(--vscode-errorForeground); white-space: pre-wrap; }
.mono, code, td.mono { font-family: var(--vscode-editor-font-family); font-size: var(--vscode-editor-font-size); }
button { background: var(--vscode-button-background); color: var(--vscode-button-foreground); border: none; padding: 4px 10px; border-radius: 2px; cursor: pointer; }
button:hover { background: var(--vscode-button-hoverBackground); }
button.secondary { background: var(--vscode-button-secondaryBackground); color: var(--vscode-button-secondaryForeground); }
button:disabled { opacity: 0.5; cursor: default; }
input, select, textarea { background: var(--vscode-input-background); color: var(--vscode-input-foreground); border: 1px solid var(--vscode-input-border, transparent); padding: 3px 6px; }
textarea { width: 100%; box-sizing: border-box; font-family: var(--vscode-editor-font-family); }
.controls { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin: 6px 0; }
.controls.end { justify-content: flex-end; }
#slider { width: 100%; margin-top: 8px; }
.ticks { position: relative; height: 14px; }
.tick { position: absolute; top: 0; width: 2px; height: 12px; background: var(--vscode-charts-orange); cursor: pointer; }
.cards { display: flex; flex-direction: column; gap: 6px; }
.card { border: 1px solid var(--vscode-panel-border); border-radius: 4px; padding: 6px 10px; cursor: pointer; display: flex; gap: 10px; align-items: baseline; flex-wrap: wrap; }
.card.selected { border-color: var(--vscode-focusBorder); background: var(--vscode-list-activeSelectionBackground); color: var(--vscode-list-activeSelectionForeground); }
.badge { border-radius: 8px; padding: 0 7px; font-size: 0.85em; background: var(--vscode-badge-background); color: var(--vscode-badge-foreground); }
.badge.overridden { background: var(--vscode-charts-purple); color: #fff; }
.badge.simulated { background: var(--vscode-charts-orange); color: #000; }
.badge.awaiting_reply, .badge.changed { background: var(--vscode-charts-red); color: #fff; }
.badge.same { background: var(--vscode-charts-green); color: #000; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; vertical-align: top; padding: 4px 6px; border-bottom: 1px solid var(--vscode-panel-border); }
td.mono { word-break: break-word; }
.split { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
.split > div { border: 1px solid var(--vscode-panel-border); border-radius: 4px; padding: 6px 10px; overflow-wrap: anywhere; }
.change { margin: 2px 0 2px 12px; }
dialog { background: var(--vscode-editor-background); color: var(--vscode-foreground); border: 1px solid var(--vscode-focusBorder); width: min(640px, 90vw); }
dialog::backdrop { background: rgba(0, 0, 0, 0.4); }
`;

// Plain browser JavaScript run inside the webview. It avoids template
// interpolation so it can live in this TypeScript template string.
const SCRIPT = `
(function () {
  const vscode = acquireVsCodeApi();
  const saved = vscode.getState() || {};
  const state = { timelines: [], selected: saved.selected || 0, calls: null, modal: null };
  let nextId = 1;
  const waiting = new Map();
  const $ = (id) => document.getElementById(id);

  function esc(text) {
    return String(text == null ? "" : text)
      .replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  }

  function request(command, args) {
    const id = nextId++;
    vscode.postMessage({ kind: "request", id: id, command: command, args: args || {} });
    return new Promise(function (resolve, reject) { waiting.set(id, { resolve: resolve, reject: reject }); });
  }

  function showError(text) {
    const el = $("error");
    el.textContent = text || "";
    el.hidden = !text;
  }

  function select(id) {
    state.selected = id;
    vscode.setState({ selected: id });
  }

  async function refresh() {
    showError("");
    try {
      const body = await request("morrow/timelines", {});
      state.timelines = body.timelines || [];
      if (!state.timelines.some(function (t) { return t.timeline_id === state.selected; })) {
        select(0);
      }
      renderTimelines();
      renderCompareChoices();
      await loadCalls();
    } catch (error) {
      showError(String(error));
    }
  }

  function selectedTimeline() {
    return state.timelines.find(function (t) { return t.timeline_id === state.selected; });
  }

  function renderTimelines() {
    const root = $("timelines");
    if (state.timelines.length === 0) {
      root.className = "muted";
      root.textContent = "No timelines yet.";
      return;
    }
    root.className = "cards";
    root.innerHTML = state.timelines.map(function (t) {
      const parent = t.parent == null ? "" :
        " <span class='muted'>forked from #" + t.parent + (t.fork_call_index == null ? "" : " at call #" + t.fork_call_index) + "</span>";
      const status = t.status === "complete"
        ? "<span class='mono'>" + esc(t.outcome) + "</span> <span class='muted'>" + t.steps + " steps · " + t.fuel + " fuel" + (t.simulated_host_fuel ? " (simulated)" : "") + "</span>"
        : "<span class='badge awaiting_reply'>awaiting call #" + t.pending.call_index + "</span>";
      return "<div class='card" + (t.timeline_id === state.selected ? " selected" : "") + "' data-timeline='" + t.timeline_id + "'>" +
        "<strong>#" + t.timeline_id + " " + esc(t.name) + "</strong>" + parent + " " + status + "</div>";
    }).join("");
  }

  function renderCompareChoices() {
    const options = state.timelines.filter(function (t) { return t.status === "complete"; }).map(function (t) {
      return "<option value='" + t.timeline_id + "'>#" + t.timeline_id + " " + esc(t.name) + "</option>";
    }).join("");
    const a = $("compare-a"), b = $("compare-b");
    const keepA = a.value, keepB = b.value;
    a.innerHTML = options;
    b.innerHTML = options;
    const current = selectedTimeline();
    a.value = keepA || (current && current.parent != null ? String(current.parent) : "0");
    b.value = keepB && keepB !== "0" ? keepB : String(state.selected);
    $("compare-section").hidden = state.timelines.length < 2;
  }

  async function loadCalls() {
    const timeline = selectedTimeline();
    if (!timeline) {
      return;
    }
    const body = await request("morrow/calls", { timelineId: timeline.timeline_id });
    state.calls = body;
    renderCalls(timeline, body);
    renderScrub(timeline, body);
    $("test-section").hidden = timeline.status !== "complete";
  }

  function renderCalls(timeline, body) {
    $("calls-section").hidden = false;
    $("calls-title").textContent = "on #" + timeline.timeline_id + " " + timeline.name;
    $("calls").innerHTML = body.calls.map(function (c) {
      const where = c.source ? esc(c.source) + ":" + c.line : "";
      return "<tr><td>" + c.call_index + "</td><td>" + c.step + "</td><td class='mono'>" + esc(c.extern) + "</td>" +
        "<td class='mono'>" + esc((c.args_display || []).join(", ")) + "</td>" +
        "<td class='mono'>" + esc(c.reply_display) + " <span class='badge " + c.provenance + "'>" + c.provenance + "</span></td>" +
        "<td class='muted'>" + where + "</td>" +
        "<td><button class='secondary' data-fork='" + c.call_index + "' title='Fork this timeline with a different reply to this call'>Fork…</button></td></tr>";
    }).join("") || "<tr><td colspan='7' class='muted'>No host calls.</td></tr>";
    const pending = body.pending;
    $("pending").innerHTML = pending
      ? "<p><span class='badge awaiting_reply'>awaiting reply</span> host call #" + pending.call_index + " <span class='mono'>" +
        esc(pending.extern + "(" + pending.args_display.join(", ") + ")") + "</span> " +
        "<button id='provide'>Provide reply…</button></p>"
      : "";
  }

  function renderScrub(timeline, body) {
    const complete = timeline.status === "complete";
    $("scrub").hidden = !complete;
    if (!complete) {
      return;
    }
    $("scrub-title").textContent = "#" + timeline.timeline_id + " " + timeline.name;
    const slider = $("slider");
    slider.max = String(timeline.steps);
    const step = timeline.current_step == null ? 0 : timeline.current_step;
    slider.value = String(step);
    $("step-label").textContent = "step " + step + " / " + timeline.steps + (timeline.current_step == null ? " (not shown yet)" : "");
    $("ticks").innerHTML = body.calls.map(function (c) {
      const left = timeline.steps > 0 ? (100 * c.step / timeline.steps) : 0;
      return "<span class='tick' style='left:" + left + "%' data-seek='" + c.step + "' title='#" + c.call_index + " " + esc(c.extern) + " at step " + c.step + "'></span>";
    }).join("");
  }

  async function seek(step) {
    try {
      await request("morrow/seek", { timelineId: state.selected, step: step });
    } catch (error) {
      showError(String(error));
    }
  }

  function openModal(mode, call) {
    state.modal = { mode: mode, call: call };
    const fork = mode === "fork";
    $("modal-title").textContent = fork
      ? "Fork timeline #" + state.selected + " at host call #" + call.call_index
      : "Answer host call #" + call.call_index + " on timeline #" + state.selected;
    const args = call.args_display ? call.args_display.join(", ") : "";
    $("modal-call").textContent = call.extern + "(" + args + ")";
    $("modal-reply").value = fork && call.reply ? JSON.stringify(call.reply, null, 2) : (fork && call.error ? call.error : "");
    document.querySelector("input[name=mode][value=" + (fork && call.error != null ? "error" : "json") + "]").checked = true;
    $("label-row").hidden = !fork;
    $("modal-label").value = "";
    $("modal-fuel").value = "";
    $("modal-submit").textContent = fork ? "Fork" : "Provide";
    $("modal-error").hidden = true;
    $("modal").showModal();
  }

  async function submitModal(event) {
    event.preventDefault();
    const modal = state.modal;
    if (!modal) {
      return;
    }
    const mode = document.querySelector("input[name=mode]:checked").value;
    const text = $("modal-reply").value.trim();
    const args = {};
    if (mode === "error") {
      args.replyError = text;
    } else {
      try {
        args.replyJson = JSON.parse(text);
      } catch (error) {
        $("modal-error").textContent = "The reply is not valid JSON: " + error.message;
        $("modal-error").hidden = false;
        return;
      }
    }
    const fuel = $("modal-fuel").value.trim();
    if (fuel !== "") {
      args.hostFuel = Number(fuel);
    }
    try {
      let result;
      if (modal.mode === "fork") {
        args.fromTimelineId = state.selected;
        args.callIndex = modal.call.call_index;
        const label = $("modal-label").value.trim();
        if (label) {
          args.label = label;
        }
        result = await request("morrow/fork", args);
      } else {
        args.timelineId = state.selected;
        result = await request("morrow/provide", args);
      }
      $("modal").close();
      state.modal = null;
      select(result.timelineId);
      await refresh();
    } catch (error) {
      $("modal-error").textContent = String(error);
      $("modal-error").hidden = false;
    }
  }

  function renderChanges(label, diff) {
    if (!diff || !diff.changes || diff.changes.length === 0) {
      return "";
    }
    return diff.changes.map(function (c) {
      return "<div class='change mono'>" + esc(label) + " " + esc(c.path) + ": <span class='muted'>" + esc(c.kind) + "</span> " +
        esc(c.before_display || "(none)") + " &rarr; " + esc(c.after_display || "(none)") + "</div>";
    }).join("") + (diff.truncated ? "<div class='change muted'>more changes omitted</div>" : "");
  }

  function delta(a, b) {
    return b === a ? "unchanged" : (b > a ? "+" + (b - a) : "-" + (a - b));
  }

  async function compare() {
    const a = Number($("compare-a").value), b = Number($("compare-b").value);
    try {
      const d = await request("morrow/compare", { timelineA: a, timelineB: b });
      const name = function (id) {
        const t = state.timelines.find(function (x) { return x.timeline_id === id; });
        return "#" + id + " " + esc(t ? t.name : "");
      };
      const divergence = d.divergence_step_a == null && d.divergence_step_b == null
        ? "The timelines are identical."
        : "Diverge after " + d.common_prefix_steps + " common steps (step " + d.divergence_step_a + " | " + d.divergence_step_b + ")" +
          (d.divergence_call_index == null ? "" : ", first at host call #" + d.divergence_call_index) + ".";
      const rows = d.call_comparisons.map(function (c) {
        const badge = c.status === "same" ? "same" : "changed";
        return "<div><strong>#" + c.call_index + "</strong> <span class='mono'>" + esc(c.extern_a || "—") + "</span> <span class='muted'>step " + (c.step_a == null ? "—" : c.step_a) + "</span></div>" +
          "<div><strong>#" + c.call_index + "</strong> <span class='mono'>" + esc(c.extern_b || "—") + "</span> <span class='muted'>step " + (c.step_b == null ? "—" : c.step_b) + "</span> " +
          "<span class='badge " + badge + "'>" + esc(c.status) + "</span>" + renderChanges("args", c.arg_diff) + renderChanges("reply", c.reply_diff) + "</div>";
      }).join("");
      $("diff").innerHTML =
        "<p>" + divergence + " Outcome " + (d.outcome_changed ? "<span class='badge changed'>changed</span>" : "<span class='badge same'>same</span>") + "</p>" +
        "<div class='split'><div><strong>" + name(d.timeline_a) + "</strong></div><div><strong>" + name(d.timeline_b) + "</strong></div>" +
        "<div class='mono'>" + esc(d.outcome_a) + "</div><div class='mono'>" + esc(d.outcome_b) + renderChanges("outcome", d.outcome_diff) + "</div>" +
        rows +
        "<div class='muted'>fuel " + d.fuel_a + " · mem_peak " + d.mem_peak_a + " · " + d.steps_a + " steps</div>" +
        "<div class='muted'>fuel " + d.fuel_b + " (" + delta(d.fuel_a, d.fuel_b) + ")" + (d.fuel_simulated ? " simulated" : "") +
        " · mem_peak " + d.mem_peak_b + " (" + delta(d.mem_peak_a, d.mem_peak_b) + ") · " + d.steps_b + " steps</div></div>";
    } catch (error) {
      $("diff").innerHTML = "<p class='error'>" + esc(String(error)) + "</p>";
    }
  }

  document.addEventListener("click", function (event) {
    const target = event.target;
    if (!(target instanceof HTMLElement)) {
      return;
    }
    const card = target.closest("[data-timeline]");
    if (card) {
      select(Number(card.getAttribute("data-timeline")));
      renderTimelines();
      renderCompareChoices();
      loadCalls().catch(function (error) { showError(String(error)); });
      return;
    }
    if (target.hasAttribute("data-fork") && state.calls) {
      const index = Number(target.getAttribute("data-fork"));
      const call = state.calls.calls.find(function (c) { return c.call_index === index; });
      if (call) {
        openModal("fork", call);
      }
      return;
    }
    if (target.id === "provide" && state.calls && state.calls.pending) {
      openModal("provide", state.calls.pending);
      return;
    }
    if (target.hasAttribute("data-seek")) {
      seek(Number(target.getAttribute("data-seek")));
      return;
    }
    const step = target.getAttribute("data-step");
    if (step) {
      request(step, { threadId: state.selected + 1 }).catch(function (error) { showError(String(error)); });
    }
  });

  $("refresh").addEventListener("click", refresh);
  $("compare").addEventListener("click", compare);
  $("slider").addEventListener("change", function () { seek(Number($("slider").value)); });
  $("modal-form").addEventListener("submit", submitModal);
  $("modal-cancel").addEventListener("click", function () { $("modal").close(); state.modal = null; });
  $("create-test").addEventListener("click", function () {
    vscode.postMessage({ kind: "createTest", timelineId: state.selected, testName: $("test-name").value.trim() });
  });

  window.addEventListener("message", function (event) {
    const message = event.data;
    if (message.kind === "response") {
      const pending = waiting.get(message.id);
      if (pending) {
        waiting.delete(message.id);
        if (message.ok) {
          pending.resolve(message.body || {});
        } else {
          pending.reject(message.error);
        }
      }
    } else if (message.kind === "session") {
      $("session").textContent = message.name ? "session: " + message.name : "no session";
      if (message.name) {
        refresh();
      } else {
        state.timelines = [];
        renderTimelines();
        ["scrub", "calls-section", "compare-section", "test-section"].forEach(function (id) { $(id).hidden = true; });
      }
    } else if (message.kind === "event") {
      if (message.event === "stopped" && message.body && typeof message.body.threadId === "number") {
        select(message.body.threadId - 1);
      }
      refresh();
    }
  });

  vscode.postMessage({ kind: "ready" });
})();
`;
