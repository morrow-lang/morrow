//! Idiomatic native Rust versions of every workload, the zero-overhead baseline.

use morrow_core::sha256::sha256_hex;

const MAX_ROWS: usize = 12;

/// Rank branches matching `current` (or equal to `default_branch`) like `completer.mr`.
pub fn complete(branches: &[&str], current: &str, default_branch: &str) -> Vec<String> {
    let mut rows: Vec<(i64, &str)> = branches
        .iter()
        .filter(|b| **b == default_branch || b.starts_with(current))
        .map(|b| {
            let weight = if *b == default_branch {
                1000
            } else {
                100 - i64::try_from(b.len()).unwrap_or(i64::MAX)
            };
            (weight, *b)
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    rows.truncate(MAX_ROWS);
    rows.into_iter().map(|(_, name)| name.to_owned()).collect()
}

/// Number of primes `<= n`.
pub fn sieve(n: i64) -> i64 {
    let n = usize::try_from(n).unwrap_or(0);
    let mut composite = vec![false; n + 1];
    let mut count = 0;
    for i in 2..=n {
        if !composite[i] {
            count += 1;
            let mut j = i * i;
            while j <= n {
                composite[j] = true;
                j += i;
            }
        }
    }
    count
}

/// Naive recursive Fibonacci.
pub fn fib(n: i64) -> i64 {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

/// Minimal JSON value, enough for the benchmark config.
enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        self.skip_ws();
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!(
                "expected `{}` at byte {}",
                char::from(byte),
                self.pos
            ))
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        if self.bytes.get(self.pos..self.pos + word.len()) == Some(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::Str),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(format!("unexpected byte at {}", self.pos)),
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.expect(b'{')?;
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(fields));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.expect(b':')?;
            fields.push((key, self.value()?));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(fields));
                }
                _ => return Err(format!("expected `,` or `}}` at byte {}", self.pos)),
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(format!("expected `,` or `]` at byte {}", self.pos)),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let start = self.pos;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            let chunk =
                std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
            out.push_str(chunk);
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    let esc = self.bytes.get(self.pos + 1).copied();
                    self.pos += 2;
                    let c = match esc {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            let hex = self
                                .bytes
                                .get(self.pos..self.pos + 4)
                                .and_then(|h| std::str::from_utf8(h).ok())
                                .and_then(|h| u32::from_str_radix(h, 16).ok())
                                .ok_or("bad \\u escape")?;
                            self.pos += 4;
                            char::from_u32(hex).ok_or("unsupported \\u escape")?
                        }
                        _ => return Err(String::from("bad escape")),
                    };
                    out.push(c);
                }
                _ => return Err(String::from("unterminated string")),
            }
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()
            .and_then(|digits| digits.parse().ok())
            .map(Json::Int)
            .ok_or_else(|| format!("only integers are supported (byte {start})"))
    }
}

struct Config {
    name: String,
    version: String,
    features: Vec<String>,
    jobs: i64,
    musl: bool,
}

fn config_from(json: Json) -> Result<Config, String> {
    let Json::Obj(fields) = json else {
        return Err(String::from("expected an object"));
    };
    let (mut name, mut version, mut features, mut jobs, mut musl) = (None, None, None, None, None);
    for (key, value) in fields {
        match (key.as_str(), value) {
            ("name", Json::Str(s)) => name = Some(s),
            ("version", Json::Str(s)) => version = Some(s),
            ("features", Json::Arr(items)) => {
                let mut list = Vec::with_capacity(items.len() + 1);
                for item in items {
                    let Json::Str(s) = item else {
                        return Err(String::from("feature must be a string"));
                    };
                    list.push(s);
                }
                features = Some(list);
            }
            ("jobs", Json::Int(n)) => jobs = Some(n),
            ("musl", Json::Bool(b)) => musl = Some(b),
            ("name" | "version" | "features" | "jobs" | "musl", _) => {
                return Err(format!("field `{key}` has the wrong type"));
            }
            _ => {}
        }
    }
    Ok(Config {
        name: name.ok_or("missing name")?,
        version: version.ok_or("missing version")?,
        features: features.ok_or("missing features")?,
        jobs: jobs.ok_or("missing jobs")?,
        musl: musl.ok_or("missing musl")?,
    })
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Decode `text`, double `jobs`, add `static` for musl, and hash the canonical JSON.
pub fn json_digest(text: &str) -> String {
    let parsed = Parser {
        bytes: text.as_bytes(),
        pos: 0,
    }
    .value()
    .and_then(config_from);
    let mut cfg = match parsed {
        Ok(cfg) => cfg,
        Err(message) => return format!("error: {message}"),
    };
    cfg.jobs *= 2;
    if cfg.musl {
        cfg.features.push(String::from("static"));
    }
    let mut out = String::with_capacity(128);
    out.push_str("{\"name\":");
    push_json_string(&mut out, &cfg.name);
    out.push_str(",\"version\":");
    push_json_string(&mut out, &cfg.version);
    out.push_str(",\"features\":[");
    for (i, feature) in cfg.features.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, feature);
    }
    out.push_str("],\"jobs\":");
    out.push_str(&cfg.jobs.to_string());
    out.push_str(",\"musl\":");
    out.push_str(if cfg.musl { "true" } else { "false" });
    out.push('}');
    sha256_hex(out.as_bytes())
}
