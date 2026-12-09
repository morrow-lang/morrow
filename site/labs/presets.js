// Presets for the playground labs: source text, host interfaces, and default inputs.
//
// Pure data with no DOM access, so Node can import it and run every preset against the
// bundled WASM module.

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

const HOST_SHOP = `/// Host interface for a small shop backend.
pub extern fn price_cents(sku: String) -> Int
`;

export const PRESETS = {
  diagnostics: {
    title: "Compiler Diagnostics",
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
  "time-travel": {
    title: "Time Travel Debugger",
    file: "order.mr",
    blurb: "Record one run, then drag the scrubber across every instruction. Each stop shows the source line, the call stack, named locals, memory, fuel, and the host calls made so far. Edit the script or the host replies and the recording updates.",
    root: "main",
    libs: { host: HOST_SHOP },
    export: "main",
    args: '[["kb-75", "mouse-2", "hub-usb4"], 3]',
    replies: '{"host.price_cents": [12900, 5900, 7900]}',
    fuel: 20000,
    source: `import host

/// Price one order line. Three or more of a kind get 10% off.
fn line_total(sku: String, qty: Int) -> Int {
    let cents = host.price_cents(sku)
    let subtotal = cents * qty
    if qty >= 3 {
        subtotal - subtotal / 10
    } else {
        subtotal
    }
}

pub fn main(skus: List<String>, qty: Int) -> String {
    let mut total = 0
    let mut priciest = ""
    let mut top = 0
    for sku in skus {
        let line = line_total(sku, qty)
        if line > top {
            top = line
            priciest = sku
        }
        total += line
    }
    f"total {total} cents, priciest line: {priciest}"
}
`,
  },
  checkpoint: {
    title: "Checkpoint Handoff",
    file: "batch.mr",
    blurb: "Pause a run in Worker A, freeze it into MRCK v1 bytes, and terminate that worker for real. A brand-new Worker B thaws the bytes and finishes with the same value, fuel, and peak memory as an uninterrupted run.",
    root: "main",
    libs: { host: HOST_SHOP },
    export: "main",
    args: '[["kb-75", "mouse-2", "hub-usb4", "cable-c"]]',
    replies: '{"host.price_cents": [12900, 5900, 7900, 1500]}',
    fuel: 5000,
    memory: 65536,
    depth: 64,
    source: `import host

/// Total an order. Each price lookup pauses the VM on a host call.
pub fn main(skus: List<String>) -> String {
    let mut total = 0
    let mut priced: List<String> = []
    for sku in skus {
        let cents = host.price_cents(sku)
        total += cents
        priced.push(f"{sku}={cents}")
    }
    let lines = priced.join(", ")
    f"{skus.len()} items, {total} cents ({lines})"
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

export const LAB_ORDER = ["diagnostics", "config", "time-travel", "checkpoint", "capabilities", "tests"];

// Old lab links keep working.
export const LAB_ALIASES = { "break-it": "diagnostics", stepper: "time-travel" };

export { CAP_NET_LINE, CAP_PURE_LINE };

// Swap the pure status line in the capability preset for a host.net_fetch call, or back.
export function toggleNetFetch(source) {
  if (source.includes(CAP_NET_LINE)) return source.replace(CAP_NET_LINE, CAP_PURE_LINE);
  if (source.includes(CAP_PURE_LINE)) return source.replace(CAP_PURE_LINE, CAP_NET_LINE);
  return null;
}

// Replace the number after `field:` or `field =` in a config source.
export function tweakConfig(source, field, value) {
  const re = new RegExp(`(\\b${field}\\s*[:=]\\s*)\\d+`);
  return re.test(source) ? source.replace(re, `$1${value}`) : null;
}

// All modules of a preset, with `source` as the root module.
export function sourcesFor(preset, source) {
  return { ...preset.libs, [preset.root]: source };
}
