use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use morrow::{
    Applicability, CompileError, CompileLimits, CompileOptions, DebugSidecar, Diagnostic, Program,
    RenderOptions, SourceId, SourceSet, compile_with_debug_sidecar, compile_with_options,
    diagnostics_to_json, format_source, render_diagnostics,
};

use crate::json::{self, Json, Response};

pub struct Sources<'a> {
    pub root: &'a str,
    pub modules: &'a BTreeMap<String, Json>,
}

impl Sources<'_> {
    fn source_set(&self, override_root: Option<&str>) -> Result<SourceSet, String> {
        let mut sources = SourceSet::new();
        // Add the root module first, then libraries in deterministic sorted order, matching the
        // CLI so compiled program digests and recorded transcripts replay identically.
        if let Some(value) = self.modules.get(self.root) {
            let text = value
                .as_str()
                .ok_or_else(|| format!("source for `{}` must be a string", self.root))?;
            sources
                .add(self.root, override_root.unwrap_or(text))
                .map_err(|err| err.to_string())?;
        }
        for (name, value) in self.modules {
            if name == self.root {
                continue;
            }
            let text = value
                .as_str()
                .ok_or_else(|| format!("source for `{name}` must be a string"))?;
            sources.add(name, text).map_err(|err| err.to_string())?;
        }
        Ok(sources)
    }

    pub fn compile(&self, include_tests: bool) -> Result<(Arc<Program>, SourceSet), String> {
        let sources = self.source_set(None).map_err(|message| error(&message))?;
        let program = compile_with_options(&sources, self.root, &options(include_tests))
            .map_err(|err| compile_error(&err))?;
        Ok((program, sources))
    }

    pub fn config(&self) -> Result<morrow::config::ConfigProgram, String> {
        let sources = self.source_set(None).map_err(|message| error(&message))?;
        morrow::config::ConfigProgram::compile(&sources, self.root, &options(false))
            .map_err(|err| compile_error(&err))
    }

    /// Compile with a local-name debug sidecar (the program is identical to `compile`).
    pub fn compile_debug(&self) -> Result<(Arc<Program>, SourceSet, DebugSidecar), String> {
        let sources = self.source_set(None).map_err(|message| error(&message))?;
        compile_with_debug_sidecar(&sources, self.root, &options(false))
            .map_err(|err| compile_error(&err))
    }

    pub fn apply_fixes(&self) -> Result<String, String> {
        let mut current = self
            .modules
            .get(self.root)
            .and_then(Json::as_str)
            .ok_or_else(|| format!("missing source for root module `{}`", self.root))?
            .to_owned();
        let mut applied = 0u32;
        // Match the CLI's four passes. A new pass can expose fixes hidden by an earlier error.
        for _ in 0..4 {
            let sources = self.source_set(Some(&current))?;
            let Some(root) = sources.get_by_name(self.root) else {
                break;
            };
            let Err(err) = compile_with_options(&sources, self.root, &options(true)) else {
                break;
            };
            let (edits, count) = plan_fixes(err.diagnostics(), root.id, &current);
            if count == 0 {
                break;
            }
            current = apply_edits(&current, edits)?;
            applied = applied.saturating_add(count);
        }
        let mut response = Response::new(true);
        response.number("applied", applied);
        response.text("source", &current);
        Ok(response.finish())
    }
}

fn options(include_tests: bool) -> CompileOptions {
    CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    }
}

pub fn error(message: &str) -> String {
    let mut response = Response::new(false);
    response.text("error", message);
    response.finish()
}

pub fn compile_error(err: &CompileError) -> String {
    diagnostics(err.diagnostics(), err.sources())
}

fn diagnostics(diags: &[Diagnostic], sources: &SourceSet) -> String {
    let mut response = Response::new(false);
    // Keep diagnostic spans and code actions identical to the CLI and FFI.
    let encoded = diagnostics_to_json(diags, Some(sources));
    let decoded = json::parse(&encoded).ok();
    let structured = decoded
        .as_ref()
        .and_then(|report| report.get("diagnostics"))
        .and_then(Json::as_array)
        .unwrap_or_default();
    let w = response.field("diagnostics");
    w.push_char('[');
    for (i, diag) in structured.iter().enumerate() {
        if i != 0 {
            w.push_char(',');
        }
        let mut diag = diag.clone();
        if let Json::Object(fields) = &mut diag {
            fields
                .entry("fixes".to_owned())
                .or_insert_with(|| Json::Array(Vec::new()));
        }
        diag.write(w);
    }
    w.push_char(']');
    response.text(
        "rendered",
        &render_diagnostics(diags, Some(sources), RenderOptions::plain()),
    );
    let w = response.field("fixes");
    w.push_char('[');
    let fixes = structured
        .iter()
        .filter_map(|diag| diag.get("fixes").and_then(Json::as_array))
        .flatten();
    for (i, fix) in fixes.enumerate() {
        if i != 0 {
            w.push_char(',');
        }
        fix.write(w);
    }
    w.push_char(']');
    response.finish()
}

pub fn format(source: &str) -> String {
    match format_source(source) {
        Ok(source) => {
            let mut response = Response::new(true);
            response.text("source", &source);
            response.finish()
        }
        Err(diags) => {
            let mut sources = SourceSet::new();
            if let Err(err) = sources.add("main", source) {
                return error(&err.to_string());
            }
            diagnostics(&diags, &sources)
        }
    }
}

type Edit<'a> = (Range<usize>, &'a str);

const fn conflicts(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start == b.start || (a.start < b.end && b.start < a.end)
}

fn plan_fixes<'a>(diags: &'a [Diagnostic], root: SourceId, text: &str) -> (Vec<Edit<'a>>, u32) {
    let mut accepted: Vec<Edit<'_>> = Vec::new();
    let mut count = 0u32;
    for diag in diags {
        for fix in &diag.fixes {
            if fix.applicability != Applicability::MachineApplicable || fix.edits.is_empty() {
                continue;
            }
            let candidate: Option<Vec<_>> = fix
                .edits
                .iter()
                .map(|edit| {
                    let range = usize::try_from(edit.span.start).ok()?
                        ..usize::try_from(edit.span.end).ok()?;
                    if edit.span.source != root || text.get(range.clone()).is_none() {
                        return None;
                    }
                    Some((range, edit.new_text.as_str()))
                })
                .collect();
            let Some(mut candidate) = candidate else {
                continue;
            };
            candidate.sort_by_key(|(range, _)| range.start);
            if candidate.iter().all(|edit| accepted.contains(edit)) {
                break;
            }
            if candidate
                .iter()
                .zip(candidate.iter().skip(1))
                .any(|(a, b)| conflicts(&a.0, &b.0))
                || candidate
                    .iter()
                    .any(|a| accepted.iter().any(|b| conflicts(&a.0, &b.0)))
            {
                continue;
            }
            accepted.extend(candidate);
            count = count.saturating_add(1);
            break;
        }
    }
    (accepted, count)
}

fn apply_edits(text: &str, mut edits: Vec<Edit<'_>>) -> Result<String, String> {
    edits.sort_by_key(|(range, _)| range.start);
    let mut source = String::new();
    let mut cursor = 0;
    for (range, replacement) in edits {
        let prefix = text
            .get(cursor..range.start)
            .ok_or("invalid compiler fix range")?;
        source.push_str(prefix);
        source.push_str(replacement);
        cursor = range.end;
    }
    let tail = text.get(cursor..).ok_or("invalid compiler fix tail")?;
    source.push_str(tail);
    Ok(source)
}
