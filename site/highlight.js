// Shared zero-dependency syntax highlighter for morrow-lang.org.
// Exposes window.MorrowHighlight = { highlight, highlightOutput, langLabel }.
(() => {
  "use strict";

  const LANGS = {
    morrow: {
      label: "morrow",
      line: "//",
      kw: "import as pub const patch record enum impl fn pure uses self extern expect let mut if else match for in while break continue return true false type test mock",
      ty: "Int Float Bool String Unit List Map Option Result Some None Ok Err",
    },
    rust: {
      label: "rust",
      line: "//",
      block: true,
      kw: "use let mut fn pub struct enum impl match if else loop for in while break continue return true false as ref move async await where self Self crate mod const static trait type unsafe dyn",
      ty: "Some None Ok Err Vec String Option Result Box Arc i64 u64 usize bool str",
    },
    c: {
      label: "c",
      line: "//",
      block: true,
      kw: "#include #define static const struct typedef enum return if else for while switch case break void int char bool size_t uint8_t uint32_t uint64_t int64_t NULL sizeof true false",
      ty: "",
    },
    cpp: {
      label: "c++",
      line: "//",
      block: true,
      kw: "#include auto const constexpr return if else for while switch case break void int char bool std namespace using static struct class template typename nullptr true false noexcept",
      ty: "span string string_view vector optional expected",
    },
    zig: {
      label: "zig",
      line: "//",
      kw: "const var fn pub try catch defer errdefer return if else switch for while struct enum union anyerror error null undefined true false and or orelse",
      ty: "i64 u64 u32 usize f64 bool void",
    },
    go: {
      label: "go",
      line: "//",
      block: true,
      kw: "package import func var const return if else switch case default for range defer go chan select nil true false type struct interface map make len",
      ty: "int int64 uint64 float64 bool string byte error any",
    },
    python: {
      label: "python",
      line: "#",
      kw: "import from def async await return with as if elif else for in while break continue pass raise try except finally class lambda yield and or not is None True False",
      ty: "int float str bool list dict tuple set bytes object",
    },
    swift: {
      label: "swift",
      line: "//",
      block: true,
      kw: "import let var func struct enum class actor protocol extension public private try await async throws throw return if else guard case default catch do in for while switch break nil true false self Self",
      ty: "Int Int64 Double Bool String Array Dictionary Optional Result",
    },
    csharp: {
      label: "c#",
      line: "//",
      block: true,
      kw: "using namespace public private internal static readonly sealed partial class struct record enum interface var void return if else switch case default for foreach in while break continue await async new try catch finally throw null true false out ref is as",
      ty: "string int long double bool Task ValueTask List Dictionary Span Memory",
    },
    java: {
      label: "java",
      line: "//",
      block: true,
      kw: "package import public private protected static final sealed permits class record interface enum void return if else switch case default for while break continue new try catch finally throw throws var null true false instanceof",
      ty: "String List Map Optional CompletableFuture Long Integer Double Boolean",
    },
    js: {
      label: "js",
      line: "//",
      block: true,
      kw: "import export from default const let var function async await return if else switch case for of in while break continue try catch finally throw new typeof instanceof null undefined true false class extends",
      ty: "Promise Map Set Array BigInt Number String Boolean Uint8Array URL",
    },
    ts: {
      label: "typescript",
      line: "//",
      block: true,
      kw: "import export from default type interface const let var function async await return if else switch case for of in while break continue try catch finally throw new typeof instanceof as readonly null undefined true false class extends",
      ty: "Promise Map Set Array Record bigint number string boolean void unknown Uint8Array",
    },
    odin: {
      label: "odin",
      line: "//",
      block: true,
      kw: "package import foreign proc struct enum union bit_set when if else for in switch case defer return break continue cast auto_cast transmute distinct using context nil true false or_return or_else",
      ty: "int i64 u64 u32 f64 bool string cstring rawptr",
    },
    crystal: {
      label: "crystal",
      line: "#",
      kw: "require lib fun struct enum union class module def end do if elsif else unless case when while until for in return break next yield begin rescue ensure raise nil true false self typeof pointerof out alias",
      ty: "Int32 Int64 UInt64 Float64 Bool String Array Hash Slice Pointer Nil",
    },
    ruby: {
      label: "ruby",
      line: "#",
      kw: "require require_relative module class def end do if elsif else unless case when while until for in return break next yield begin rescue ensure raise nil true false self and or not",
      ty: "Fiddle Integer Float String Array Hash Symbol TrueClass FalseClass NilClass",
    },
    julia: {
      label: "julia",
      line: "#",
      kw: "module baremodule using import export struct mutable abstract primitive function macro begin end do if elseif else for in while break continue return try catch finally throw const local global let where isa nothing true false ccall",
      ty: "Int64 UInt64 UInt32 Float64 Bool String Vector Dict Ptr Cvoid Csize_t Cstring",
    },
    ada: {
      label: "ada",
      line: "--",
      kw: "with use package body is begin end procedure function return type subtype record array access constant in out aliased limited tagged private null if then elsif else case when loop while for reverse exit declare exception others raise pragma new of range mod rem and or not xor",
      ty: "Integer Boolean String Float Long_Long_Integer Interfaces C",
    },
    d: {
      label: "d",
      line: "//",
      block: true,
      kw: "module import extern public private const immutable auto enum struct class union interface alias template ref out in inout return if else switch case default for foreach while break continue try catch finally throw scope defer nothrow pure nogc safe trusted system null true false void cast typeof",
      ty: "int long ulong uint size_t double bool string char ubyte",
    },
    nim: {
      label: "nim",
      line: "#",
      kw: "import from export include proc func method template macro iterator converter type object enum distinct ref ptr var let const if elif else case of for in while break continue return yield defer try except finally raise discard block when nil true false and or not xor shl shr mod div as",
      ty: "int int64 uint64 uint32 float64 bool string seq cstring pointer",
    },
    lua: {
      label: "lua",
      line: "--",
      kw: "local function return end if then elseif else for in do while repeat until break and or not nil true false require",
      ty: "",
    },
    rhai: {
      label: "rhai",
      line: "//",
      block: true,
      kw: "fn let const if else switch loop while for in break continue return throw try catch true false private import export as",
      ty: "Engine Scope Dynamic EvalAltResult",
    },
    json: { label: "json", line: null, kw: "true false null", ty: "" },
    yaml: { label: "yaml", line: "#", kw: "true false null yes no", ty: "", kv: true },
    toml: { label: "toml", line: "#", kw: "true false", ty: "", kv: true },
    kdl: { label: "kdl", line: "//", block: true, kw: "true false null", ty: "" },
    ini: { label: "ini", line: "#", kw: "true false", ty: "", kv: true },
    sh: {
      label: "shell",
      line: "#",
      kw: "morrow cargo git curl tar cd npm code mkdir cp jq yq kubectl terraform hx go python3 swift zig echo export brew nix omarchy pacman sudo ruby julia crystal odin nim ldc2 gnatmake gprbuild dotnet java javac bun deno node rm cat grep test chmod",
      ty: "",
      flags: true,
    },
    bash: null,
    text: { label: "output", line: null, kw: "", ty: "" },
  };
  LANGS.bash = LANGS.sh;
  LANGS.javascript = LANGS.js;
  LANGS.typescript = LANGS.ts;
  LANGS.cs = LANGS.csharp;
  LANGS.py = LANGS.python;

  const seen = new Set();
  for (const lang of Object.values(LANGS)) {
    if (!lang || seen.has(lang)) continue;
    seen.add(lang);
    lang.kwSet = new Set(lang.kw.split(/\s+/).filter(Boolean));
    lang.tySet = new Set(lang.ty.split(/\s+/).filter(Boolean));
  }

  const ESC = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" };
  const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ESC[c]);
  const span = (cls, s) => `<span class="${cls}">${esc(s)}</span>`;

  function buildRegex(lang) {
    const parts = [];
    if (lang.block) parts.push(String.raw`\/\*[\s\S]*?\*\/`);
    if (lang.line === "//") parts.push(String.raw`\/\/[^\n]*`);
    if (lang.line === "#") parts.push(String.raw`(?:^|(?<=\s))#[^\n]*`);
    if (lang.line === "--") parts.push(String.raw`--[^\n]*`);
    const comment = parts.length ? `(${parts.join("|")})` : "(\\b\\B)";
    const string = String.raw`(r#"[\s\S]*?"#|[rfb]?"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*')`;
    const number = String.raw`(\b(?:0[xX][0-9a-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?)\b)`;
    const flag = lang.flags ? String.raw`((?<=\s)--?[A-Za-z][\w-]*)` : "(\\b\\B)";
    const ident = String.raw`(#?[A-Za-z_][A-Za-z0-9_]*)`;
    return new RegExp(`${comment}|${string}|${number}|${flag}|${ident}`, "gm");
  }

  function highlightOutput(code) {
    return esc(code)
      .replace(/^(error(?:\[[EW]\d{4}\])?|trap \[\w+\])/gm, '<span class="tok-err">$1</span>')
      .replace(/^(warning\[W\d{4}\])/gm, '<span class="tok-num">$1</span>')
      .replace(/\b(ok|passed|replay ok|PASS)\b(?=[.:\s]|$)/g, '<span class="tok-ok">$1</span>')
      .replace(/(= (?:help|fix|stats|note)[^\n]*)/g, '<span class="tok-dim">$1</span>');
  }

  function highlight(code, langName) {
    const key = String(langName || "text").toLowerCase();
    const lang = LANGS[key];
    if (!lang || key === "text") return highlightOutput(code);
    const isSh = key === "sh" || key === "bash";
    const re = buildRegex(lang);
    let out = "";
    let last = 0;
    let m;
    while ((m = re.exec(code)) !== null) {
      if (m[0] === "") {
        re.lastIndex += 1;
        continue;
      }
      out += esc(code.slice(last, m.index));
      last = m.index + m[0].length;
      const [tok, cm, str, num, flag, id] = m;
      if (cm) {
        out += span("tok-cm", tok);
      } else if (str) {
        out += span(key === "json" && code[last] === ":" ? "tok-ty" : "tok-str", tok);
      } else if (num && !(isSh && /[\w./-]/.test(code[m.index - 1] || ""))) {
        out += span("tok-num", tok);
      } else if (num) {
        out += esc(tok);
      } else if (flag) {
        out += span("tok-ty", tok);
      } else if (id) {
        const linePrefix = code.slice(code.lastIndexOf("\n", m.index - 1) + 1, m.index);
        if (isSh && lang.kwSet.has(id) && !/(^|[|;&(]|\$)\s*$/.test(linePrefix)) {
          out += esc(id);
        } else if (lang.kv && /^\s*[:=]/.test(code.slice(last, last + 4)) && /^\s*$/.test(linePrefix)) {
          out += span("tok-ty", id);
        } else if (lang.kwSet.has(id)) {
          out += span("tok-kw", id);
        } else if (lang.tySet.has(id)) {
          out += span("tok-ty", id);
        } else if (/^\s*\(/.test(code.slice(last, last + 4)) && !isSh && !lang.kv) {
          out += span("tok-fn", id);
        } else if (/^[A-Z]/.test(id) && !isSh && !lang.kv) {
          out += span("tok-ty", id);
        } else {
          out += esc(id);
        }
      } else {
        out += esc(tok);
      }
    }
    out += esc(code.slice(last));
    return out;
  }

  function langLabel(langName) {
    const key = String(langName || "text").toLowerCase();
    return LANGS[key] ? LANGS[key].label : langName;
  }

  window.MorrowHighlight = { highlight, highlightOutput, langLabel };
})();
