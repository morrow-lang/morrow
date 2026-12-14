// Presets for the playground labs: source text, host interfaces, and default inputs.
//
// Pure data with no DOM access, so Node can import it and run every preset against the
// bundled WASM module.

import { EDITOR_SOURCE } from "../demos/complete.js";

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

const HOST_APPROVALS = `/// Host interface for a refund desk.
pub enum Decision {
    Approved,
    Rejected,
    Escalate,
}

pub record Review {
    decision: Decision,
    reason: String,
}

/// Ask the risk service about one refund.
pub extern fn risk_review(order_id: String, cents: Int) -> Review

/// Pay the refund out. Returns the receipt id.
pub extern fn issue_refund(order_id: String, cents: Int) -> String

/// Email the customer. Returns false when the mail bounced.
pub extern fn notify_customer(order_id: String, message: String) -> Bool
`;

const HOST_TOUR = `/// Host interface for a small shop backend.
pub extern fn price_cents(sku: String) -> Int
pub extern fn audit(line: String)
pub extern fn refund(sku: String) -> Bool
`;

const PROFILE_SHARED = `/// Count tags across support tickets and report the top three.
record Count {
    tag: String,
    n: Int,
}

fn tags_of(ticket: String) -> List<String> {
    ticket.split(",").map(|t| t.trim().to_ascii_lower())
}

fn top(counts: List<Count>, k: Int) -> List<String> {
    counts.sort_by_key(|c| -c.n).slice(0, k).map(|c| f"{c.tag}={c.n}")
}

pub fn main(copies: Int) -> List<String> {
    let base = ["Billing, Bug", "billing, bug, LOGIN", "billing,invoice", "bug, login", "billing, refund"]
    let mut tickets: List<String> = []
    for _ in 0..copies {
        tickets = tickets.concat(base)
    }
    top(count_tags(tickets), 3)
}
`;

// The profiler lab's starting point: correct, but it rescans the tag list per tag.
export const PROFILE_NAIVE = `${PROFILE_SHARED}
/// Naive: rescans every tag once per distinct tag.
fn count_tags(tickets: List<String>) -> List<Count> {
    let all = tickets.flat_map(tags_of)
    all.unique().map(|tag| Count(tag, n: all.filter(|t| t == tag).len()))
}
`;

// Same answer in one pass over a sorted map. "Compare optimized version" diffs against it.
export const PROFILE_OPTIMIZED = `${PROFILE_SHARED}
/// One pass: a sorted map from tag to count.
fn count_tags(tickets: List<String>) -> List<Count> {
    let mut counts: Map<String, Int> = [:]
    for ticket in tickets {
        for tag in tags_of(ticket) {
            counts.insert(tag, counts.get(tag).unwrap_or(0) + 1)
        }
    }
    counts.keys().map(|tag| Count(tag, n: counts.get(tag).unwrap_or(0)))
}
`;

// The language tour. Each entry is a complete program with its export, arguments,
// fixed host replies, and one edit that breaks it on purpose.
export const TOUR = [
  {
    id: "complete",
    label: "Autocomplete",
    file: "complete.mr",
    blurb: 'Run `complete("ma")` to see three suggestions. Change the prefix to `mat` and run again. Which word still matches?',
    export: "complete",
    args: ["ma"],
    replies: {},
    breakLabel: "Return the wrong type",
    breakFrom: "-> List<String>",
    breakTo: "-> Int",
    source: EDITOR_SOURCE,
  },
  {
    id: "contracts",
    label: "Permissions",
    file: "checkout.mr",
    blurb: "Capability contracts: `pure fn` can never reach a host function, and `uses [...]` lists the only ones a function may reach. The compiler checks both through every call before anything runs.",
    export: "checkout",
    args: ["kb-75", true],
    replies: { "host.price_cents": 12900, "host.audit": null },
    breakLabel: "Call host.refund inside the pure fn",
    breakFrom: "    if loyal { cents - cents / 10 } else { cents }",
    breakTo: `    let _ = host.refund("kb-75")
    if loyal { cents - cents / 10 } else { cents }`,
    source: `import host

/// \`pure\`: the compiler proves no host function is reachable.
pure fn discount(cents: Int, loyal: Bool) -> Int {
    if loyal { cents - cents / 10 } else { cents }
}

/// May call these two host functions and nothing else.
pub fn checkout(sku: String, loyal: Bool) -> String uses [
    host.price_cents,
    host.audit,
] {
    let total = discount(host.price_cents(sku), loyal)
    host.audit(f"{sku} charged {total}")
    f"{sku}: {total} cents"
}
`,
  },
  {
    id: "impl",
    label: "Methods",
    file: "points.mr",
    blurb: "Static `impl` blocks add methods (`p.steps()`) and associated functions (`Point.origin()`) with no vtables. `Point(x, y)` is a field pun for `Point(x: x, y: y)`. Generic functions compile once per type they are used with.",
    export: "main",
    args: [],
    replies: {},
    breakLabel: "Pass a String where Point.moved wants an Int",
    breakFrom: "Point.origin().moved(-2, 7)",
    breakTo: `Point.origin().moved("west", 7)`,
    source: `record Point {
    x: Int,
    y: Int,
}

impl Point {
    pure fn origin() -> Point {
        Point(x: 0, y: 0)
    }

    pure fn moved(self, dx: Int, dy: Int) -> Point {
        let x = self.x + dx
        let y = self.y + dy
        Point(x, y)
    }

    pure fn steps(self) -> Int {
        abs(self.x) + abs(self.y)
    }
}

pure fn abs(n: Int) -> Int {
    if n < 0 { -n } else { n }
}

/// Generic: compiled once for each type it is used with.
pure fn last_or<T>(items: List<T>, fallback: T) -> T {
    items.last().unwrap_or(fallback)
}

pub pure fn main() -> String {
    let path = [Point.origin().moved(3, 4), Point.origin().moved(-2, 7)]
    let far = last_or(path, Point.origin())
    let heading = last_or(["north", "east"], "none")
    f"{far:?} is {far.steps()} steps away, heading {heading}"
}
`,
  },
  {
    id: "bytes",
    label: "Bytes",
    file: "bytes.mr",
    blurb: "Byte literals like `b'0'` are plain `Int` values you can match on, ranges included. F-strings take width, alignment, precision, and hex specs, and `{x:?}` prints any value in a stable debug form.",
    export: "main",
    args: ["id=42;qty=7"],
    replies: {},
    breakLabel: "Use a format spec wider than 256",
    breakFrom: "f\"{name:<6}|",
    breakTo: "f\"{name:<999}|",
    source: `/// Byte literals: b'0' is the Int 48, usable in match ranges.
pure fn kind(b: Int) -> String {
    match b {
        b'0'..=b'9' => "digit",
        b'a'..=b'z' | b'A'..=b'Z' => "letter",
        b'=' | b';' => "separator",
        _ => "other",
    }
}

pure fn digit_sum(bytes: List<Int>) -> Int {
    bytes
        .filter(|b| b >= b'0' && b <= b'9')
        .fold(0, |sum, b| sum + b - b'0')
}

pub pure fn main(input: String) -> List<String> {
    let bytes = input.bytes()
    let first = bytes.first().unwrap_or(0)
    let ratio = digit_sum(bytes).to_float() / bytes.len().to_float()
    let name = "sum"
    [
        f"first byte 0x{first:02X} is a {kind(first)}",
        f"{name:<6}|{digit_sum(bytes):>6}|",
        f"ratio {ratio:.3}, hex {digit_sum(bytes):04x}",
        f"{bytes.slice(0, 4):?}",
        f"{input:?}",
    ]
}
`,
  },
];

// Apply a tour entry's breaking edit, or undo it. Null when the anchor text is gone.
export function toggleTourBreak(entry, source) {
  if (source.includes(entry.breakTo)) return source.replace(entry.breakTo, entry.breakFrom);
  if (source.includes(entry.breakFrom)) return source.replace(entry.breakFrom, entry.breakTo);
  return null;
}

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

pub type Port = Int where self >= 1 && self <= 65535

record Web {
    port: Port = 8000,
    public: Bool = false,
}

patch WebPatch for Web

pure fn production(base: Web) -> Web {
    WebPatch(public: Some(true)).apply(base)
}

pub record Probe {
    path: String,
    interval_ms: Int,
}

pub record Deployment {
    name: String,
    image: String,
    replicas: Int,
    port: Port,
    firewall: List<Port>,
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
    let web = WebPatch(port: Some(8080)).apply(production(Web()))
    Ok(Deployment(
        name: "checkout-api",
        image: "ghcr.io/acme/checkout:1.42.0",
        replicas: replicas,
        port: web.port,
        firewall: if web.public { [web.port] } else { [] },
        timeout_ms: duration.parse("30s")?,
        memory_limit_bytes: size.parse("512MiB")?,
        allow_cidrs: [net.format_cidr(internal), net.format_cidr(office)],
        health: Probe(path: "/healthz", interval_ms: duration.parse("10s")?),
        labels: ["team": "payments", "tier": "backend"],
    ))
}
`,
  },
  replay: {
    title: "Morrow Replay",
    file: "refund.mr",
    blurb: "Step through the recording. Pick a host call and change its reply to see how the two runs diverge. Replay works offline.",
    root: "main",
    libs: { approvals: HOST_APPROVALS },
    // Links made before Replay replaced Time Travel carry scripts that `import host`.
    hiddenLibs: { host: HOST_SHOP },
    export: "handle_refund",
    args: '["O-981", 7450]',
    replies: '{"approvals.risk_review": [{"decision": "Rejected", "reason": "over the 50 EUR auto-approve limit"}], "approvals.notify_customer": [true]}',
    // What a fork answers for calls the recording never made, unless the visitor edits it.
    simulate: {
      "approvals.risk_review": { decision: "Approved", reason: "approved by a human reviewer" },
      "approvals.issue_refund": "RF-2201",
      "approvals.notify_customer": true,
    },
    fuel: 20000,
    source: `import approvals

/// Decide one refund request. The risk service has the final word.
pub fn handle_refund(order_id: String, cents: Int) -> String uses [
    approvals.risk_review,
    approvals.issue_refund,
    approvals.notify_customer,
] {
    let review = approvals.risk_review(order_id, cents)
    let note = match review.decision {
        approvals.Decision::Approved => {
            let receipt = approvals.issue_refund(order_id, cents)
            f"refunded {cents} cents, receipt {receipt}"
        },
        approvals.Decision::Rejected => f"declined: {review.reason}",
        approvals.Decision::Escalate => "sent to a human for review",
    }
    let sent = approvals.notify_customer(order_id, note)
    if sent {
        f"{order_id}: {note}"
    } else {
        f"{order_id}: {note} (email bounced)"
    }
}
`,
  },
  checkpoint: {
    title: "Checkpoint Handoff",
    file: "batch.mr",
    blurb: "Pause a script in one worker and save its state. A second worker checks the signature and continues where the first left off.",
    root: "main",
    libs: { host: HOST_SHOP },
    export: "main",
    args: '[["kb-75", "mouse-2", "hub-usb4", "cable-c"]]',
    replies: '{"host.price_cents": [12900, 5900, 7900, 1500]}',
    fuel: 5000,
    memory: 65536,
    depth: 64,
    keyId: "ops-2026-12",
    workflowId: "order-981",
    key: "demo key: a real host keeps this secret",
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
  v09: {
    title: "Language tour",
    file: TOUR[0].file,
    blurb: TOUR[0].blurb,
    root: "main",
    libs: { host: HOST_TOUR },
    source: TOUR[0].source,
  },
  profiler: {
    title: "Profiler",
    file: "tags.mr",
    blurb: "Select a function in the flame graph to see how much work it did. Compare two versions to see where you saved instructions.",
    root: "main",
    libs: {},
    export: "main",
    args: "[20]",
    optimized: PROFILE_OPTIMIZED,
    source: PROFILE_NAIVE,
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

export const LAB_ORDER = ["v09", "diagnostics", "replay", "profiler", "config", "checkpoint", "capabilities", "tests"];

// Old lab links keep working.
export const LAB_ALIASES = { "break-it": "diagnostics", "time-travel": "replay", stepper: "replay", profile: "profiler", tour: "v09" };

export { CAP_NET_LINE, CAP_PURE_LINE };

// Swap the pure status line in the capability preset for a host.net_fetch call, or back.
export function toggleNetFetch(source) {
  if (source.includes(CAP_NET_LINE)) return source.replace(CAP_NET_LINE, CAP_PURE_LINE);
  if (source.includes(CAP_PURE_LINE)) return source.replace(CAP_PURE_LINE, CAP_NET_LINE);
  return null;
}

// Replace the number after `field:` or `field =` in a config source.
export function tweakConfig(source, field, value) {
  const re = new RegExp(`(\\b${field}\\s*[:=]\\s*(?:Some\\(\\s*)?)\\d+`);
  return re.test(source) ? source.replace(re, `$1${value}`) : null;
}

// All modules of a preset, with `source` as the root module. `hiddenLibs` compile too but
// stay out of the read-only interface panel.
export function sourcesFor(preset, source) {
  return { ...preset.hiddenLibs, ...preset.libs, [preset.root]: source };
}
