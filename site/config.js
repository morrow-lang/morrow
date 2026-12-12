// Static examples use highlighting and copy buttons from docs.js.
(() => {
  "use strict";

  const tabs = [...document.querySelectorAll("[data-showcase-tab]")];
  const panels = [...document.querySelectorAll("[data-showcase-panel]")];
  if (!tabs.length) return;

  function show(key, focus) {
    tabs.forEach((tab) => {
      const active = tab.dataset.showcaseTab === key;
      tab.classList.toggle("active", active);
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
      if (active && focus) tab.focus();
    });
    panels.forEach((panel) => {
      panel.hidden = panel.dataset.showcasePanel !== key;
    });
  }

  tabs.forEach((tab, i) => {
    tab.addEventListener("click", () => show(tab.dataset.showcaseTab, false));
    tab.addEventListener("keydown", (ev) => {
      const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[ev.key];
      if (!step) return;
      ev.preventDefault();
      const next = tabs[(i + step + tabs.length) % tabs.length];
      show(next.dataset.showcaseTab, true);
    });
  });

  // `/config.html#routing` opens that example; the tab button carries the matching id.
  function showFromHash() {
    const match = tabs.find((t) => `#${t.dataset.showcaseTab}` === location.hash);
    if (match) show(match.dataset.showcaseTab, false);
    return Boolean(match);
  }

  if (!showFromHash()) show(tabs[0].dataset.showcaseTab, false);
  window.addEventListener("hashchange", showFromHash);
})();

(() => {
  "use strict";

  const presets = {
    service: {
      field: "replicas",
      hint: "Save a baseline, then change production from 4 replicas to 6. Only production should change.",
      source: `import std.duration
import std.size
import std.net

record Service {
    name: String = "api",
    replicas: Int = 2,
    timeout_ms: Int,
    cache_bytes: Int,
    allowed_network: String,
}

record Deployment {
    staging: Service,
    production: Service,
}

fn validate(svc: Service) -> Result<Service, String> {
    if svc.replicas < 1 || svc.replicas > 20 {
        return Err("replicas must be in 1..=20")
    }
    Ok(svc)
}

pub fn main() -> Result<Deployment, String> {
    let staging = Service(
        timeout_ms: duration.parse("750ms")?,
        cache_bytes: size.parse("128 MiB")?,
        allowed_network: net.format_cidr(net.parse_cidr("10.0.0.0/24")?),
    )
    let production = Service(..staging, replicas: 4, timeout_ms: duration.parse("2s")?)
    Ok(Deployment(staging: validate(staging)?, production: validate(production)?))
}

test "production overrides staging defaults" {
    let config = main().expect("valid deployment")
    assert_eq(config.production.replicas, 4)
    assert_eq(config.staging.replicas, 2)
    assert_eq(config.production.cache_bytes, 134217728)
}
`,
    },
    matrix: {
      field: "include",
      hint: "Save a baseline, then replace macos-latest with windows-latest. Check which job changes.",
      source: `record Build {
    runner: String,
    toolchain: String = "stable",
    experimental: Bool = false,
}

record Matrix {
    include: List<Build>,
}

// Use this object as the GitHub Actions strategy.matrix value.
pub fn main() -> Matrix {
    let linux = Build(runner: "ubuntu-latest")
    Matrix(include: [
        linux,
        Build(..linux, runner: "macos-latest"),
        Build(..linux, toolchain: "nightly", experimental: true),
    ])
}

test "the nightly build is experimental" {
    let jobs = main().include.filter(|job| job.toolchain == "nightly")
    assert_eq(jobs.len(), 1)
    assert(jobs.all(|job| job.experimental))
}
`,
    },
    routing: {
      field: "plugins",
      hint: "Save a baseline, then change PRIORITY from 50 to 30. Check the git-tools entry.",
      source: `pub const COMMANDS: List<String> = ["git", "gh"]
pub const PRIORITY: Int = 50

record Plugin {
    name: String,
    commands: List<String>,
    priority: Int,
}

record Routing {
    app: String,
    plugins: List<Plugin>,
}

pub fn main() -> Routing {
    Routing(app: "shell", plugins: [
        Plugin(name: "git-tools", commands: COMMANDS, priority: PRIORITY),
        Plugin(name: "files", commands: ["ls"], priority: 10),
    ])
}

test "git-tools claims git before the fallback" {
    let routes = main().plugins
    assert_eq(routes.map(|plugin| plugin.priority), [50, 10])
    assert_eq(COMMANDS, ["git", "gh"])
}
`,
    },
  };

  const studio = document.querySelector("#config-studio");
  if (!studio) return;

  const controls = studio.querySelector("#studio-controls");
  const fallback = studio.querySelector("#studio-fallback");
  const status = studio.querySelector("#studio-status");
  const preset = studio.querySelector("#studio-preset");
  const editor = studio.querySelector("#studio-source");
  const output = studio.querySelector("#studio-output");
  const stats = studio.querySelector("#studio-stats");
  const digest = studio.querySelector("#studio-digest");
  const fuel = studio.querySelector("#studio-fuel");
  const memory = studio.querySelector("#studio-memory");
  const save = studio.querySelector("#studio-save");
  const formats = [...studio.querySelectorAll("[data-studio-format]")];
  const number = new Intl.NumberFormat();

  let worker;
  let nextId = 0;
  const pending = new Map();
  let revision = 0;
  let timer;
  let evaluating = false;
  let evaluationQueued = false;
  let result;
  let baseline;
  let diff;
  let format = "yaml";
  let failed = false;

  function unavailable() {
    failed = true;
    clearTimeout(timer);
    worker?.terminate();
    pending.clear();
    controls.hidden = true;
    fallback.hidden = false;
    status.textContent = "The browser runtime could not load. The examples below work with the Morrow CLI.";
  }

  function request(op, payload, receive) {
    const id = ++nextId;
    pending.set(id, receive);
    try {
      worker.postMessage({ id, op, payload });
    } catch {
      unavailable();
    }
  }

  function errorText(response) {
    return response.rendered || response.error || "The runtime did not return a result.";
  }

  function render() {
    stats.hidden = !result?.ok;
    save.disabled = !result?.ok;
    if (result?.ok) {
      digest.textContent = result.sha256;
      fuel.textContent = number.format(result.fuel_used);
      memory.textContent = `${number.format(result.mem_peak)} B`;
    }
    if (!result) {
      output.textContent = "";
    } else if (!result.ok) {
      output.textContent = errorText(result);
    } else if (format === "diff") {
      output.textContent = diff
        ? diff.rendered || errorText(diff)
        : baseline === undefined
          ? "Choose Save baseline, then change a value in the editor."
          : "Comparing with the saved baseline…";
    } else if (format === "json_schema") {
      output.textContent = typeof result.json_schema === "string"
        ? result.json_schema
        : JSON.stringify(result.json_schema, null, 2);
    } else {
      output.textContent = result[format] ?? result[`${format}_error`] ?? "No output was returned.";
    }
  }

  function updateDiff() {
    if (format !== "diff" || baseline === undefined || !result?.ok || diff !== undefined) return;
    const currentRevision = revision;
    const oldJson = baseline;
    diff = null;
    request("config_diff", { old_json: oldJson, new_json: result.json }, (response) => {
      if (revision !== currentRevision || baseline !== oldJson) return;
      diff = response;
      render();
    });
  }

  function evaluate() {
    if (failed) return;
    if (evaluating) {
      evaluationQueued = true;
      return;
    }
    evaluating = true;
    const currentRevision = revision;
    request("config_eval", {
      root: "main",
      sources: { main: editor.value },
      export: "main",
      fuel: 100000,
      memory: 1048576,
    }, (response) => {
      evaluating = false;
      if (revision === currentRevision) {
        result = response;
        status.textContent = response.ok ? "Config evaluated." : "Config evaluation failed. See the output for details.";
        render();
        updateDiff();
      }
      if (evaluationQueued) {
        evaluationQueued = false;
        clearTimeout(timer);
        evaluate();
      }
    });
  }

  function sourceChanged(delay = 200) {
    revision += 1;
    result = undefined;
    diff = undefined;
    status.textContent = "Evaluating config…";
    render();
    clearTimeout(timer);
    timer = setTimeout(evaluate, delay);
  }

  function reset() {
    studio.querySelector("#studio-hint").textContent = presets[preset.value].hint;
    editor.value = presets[preset.value].source;
    sourceChanged(0);
  }

  function selectFormat(nextFormat) {
    format = nextFormat;
    formats.forEach((button) => {
      const active = button.dataset.studioFormat === format;
      button.classList.toggle("active", active);
      button.setAttribute("aria-pressed", String(active));
    });
    render();
    updateDiff();
  }

  preset.addEventListener("change", () => {
    baseline = undefined;
    reset();
  });
  editor.addEventListener("input", () => sourceChanged());
  studio.querySelector("#studio-reset").addEventListener("click", reset);
  studio.querySelector("#studio-typo").addEventListener("click", () => {
    const field = presets[preset.value].field;
    const label = new RegExp(`\\b${field}:`, "g");
    // Change a constructor argument rather than the field declaration.
    const matches = [...editor.value.matchAll(label)];
    const target = matches[1];
    if (target) {
      const misspelling = field[0] + field[2] + field[1] + field.slice(3);
      editor.setRangeText(misspelling, target.index, target.index + field.length, "select");
    } else {
      const typo = "\nfn field_typo() -> Int { unknown_field }\n";
      if (!editor.value.includes(typo)) editor.value += typo;
    }
    editor.focus();
    sourceChanged(0);
  });
  save.addEventListener("click", () => {
    if (!result?.ok) return;
    baseline = result.json;
    diff = undefined;
    status.textContent = "Baseline saved. Edit the source to see changes.";
    selectFormat("diff");
  });
  formats.forEach((button) => {
    button.addEventListener("click", () => selectFormat(button.dataset.studioFormat));
  });

  try {
    worker = new Worker("/wasm-worker.js");
    worker.addEventListener("error", unavailable);
    worker.addEventListener("messageerror", unavailable);
    worker.addEventListener("message", ({ data }) => {
      const receive = pending.get(data.id);
      if (!receive) return;
      pending.delete(data.id);
      receive(data);
    });
    request("init", undefined, (response) => {
      if (!response.ok || response.abi !== 1 || response.importsCount !== 0) {
        unavailable();
        return;
      }
      fallback.hidden = true;
      controls.hidden = false;
      reset();
    });
  } catch {
    unavailable();
  }
})();
