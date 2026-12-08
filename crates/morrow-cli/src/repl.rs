//! Interactive read-eval-print loop (`morrow repl`).
//!
//! Keeps session imports, declarations (`fn`, `record`, `enum`, `type`, `const`), and
//! `let` bindings in memory, infers expression types with `morrow::analyze`, compiles
//! and runs each entry inside the sandboxed VM, and supports `:type`, `:fuel`, `:reach`,
//! `:load`, `:reset`, `:help`, and `:quit`.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, IsTerminal, Write};

use morrow::{
    CompileOptions, Limits, Linker, RenderOptions, Severity, SourceSet, Vm, analyze,
    compile_with_sources, export_reaches, install_std, render_diagnostics,
};

use crate::args::{Lib, ReplArgs};
use crate::report::Failure;

const REPL_HELP: &str = "\
Commands:
  :type <expr>   Print the inferred type of <expr> without running it
  :fuel          Toggle printing fuel and peak memory after each result
  :reach <fn>    List host externs reachable from <fn> (or `pure`)
  :load <file>   Load imports and declarations from a .mr file
  :reset         Clear all session imports, definitions, and bindings
  :help          Show this help
  :quit          Exit the REPL
";

struct Session {
    libs: Vec<(String, String)>,
    imports: Vec<String>,
    decls: Vec<String>,
    bindings: Vec<String>,
    limits: Limits,
    show_fuel: bool,
}

impl Session {
    const fn new(libs: Vec<(String, String)>, limits: Limits) -> Self {
        Self {
            libs,
            imports: Vec::new(),
            decls: Vec::new(),
            bindings: Vec::new(),
            limits,
            show_fuel: true,
        }
    }

    fn build_sources(&self, root_text: &str) -> Result<SourceSet, String> {
        let mut sources = SourceSet::new();
        install_std(&mut sources).map_err(|e| e.to_string())?;
        for (name, text) in &self.libs {
            sources
                .add(name.as_str(), text.as_str())
                .map_err(|e| e.to_string())?;
        }
        sources.add("repl", root_text).map_err(|e| e.to_string())?;
        Ok(sources)
    }

    fn compose_module(
        &self,
        extra_import: Option<&str>,
        extra_decl: Option<&str>,
        body: &str,
    ) -> String {
        let mut out = String::new();
        for imp in &self.imports {
            out.push_str(imp);
            out.push('\n');
        }
        if let Some(imp) = extra_import {
            out.push_str(imp);
            out.push('\n');
        }
        for decl in &self.decls {
            out.push_str(decl);
            out.push('\n');
        }
        if let Some(decl) = extra_decl {
            out.push_str(decl);
            out.push('\n');
        }
        out.push_str(body);
        out
    }

    fn infer_expr_type(&self, expr: &str) -> Result<String, String> {
        let mut body = String::from("pub fn __repl_eval() {\n");
        for b in &self.bindings {
            let _ = writeln!(body, "    {b}");
        }
        let _ = writeln!(body, "    let __repl_out = ({expr})");
        body.push_str("    let _ = __repl_out\n}\n");
        let text = self.compose_module(None, None, &body);
        let sources = self.build_sources(&text)?;
        let index = analyze(&sources, "repl", &CompileOptions::default());
        if index
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return Err(render_diagnostics(
                &index.diagnostics,
                Some(&sources),
                RenderOptions::plain(),
            ));
        }
        if let Some(module) = index.modules.iter().find(|m| m.module_name == "repl") {
            for sym in &module.symbols {
                if sym.name == "__repl_out"
                    && let Some(ty) = sym.detail.strip_prefix("__repl_out: ")
                {
                    return Ok(ty.trim().to_owned());
                }
            }
        }
        Err(String::from("could not infer expression type"))
    }

    fn eval_expr(&self, expr: &str) -> Result<String, String> {
        let ty = self.infer_expr_type(expr)?;
        let mut body = String::new();
        if ty == "Unit" {
            body.push_str("pub fn __repl_eval() {\n");
        } else {
            let _ = writeln!(body, "pub fn __repl_eval() -> {ty} {{");
        }
        for b in &self.bindings {
            let _ = writeln!(body, "    {b}");
        }
        let _ = writeln!(body, "    {expr}");
        body.push_str("}\n");

        let text = self.compose_module(None, None, &body);
        let sources = self.build_sources(&text)?;
        let (program, full_sources) =
            compile_with_sources(&sources, "repl", &CompileOptions::default())
                .map_err(|err| err.render(RenderOptions::plain()))?;
        let linker: Linker<()> = Linker::new();
        let instance = linker.instantiate(&program).map_err(|e| e.to_string())?;
        let mut vm = Vm::new();
        match instance.call(&mut vm, &mut (), "__repl_eval", &[], self.limits) {
            Ok(outcome) => {
                let mut line = format!("{} : {ty}", outcome.value.format_canonical());
                if self.show_fuel {
                    let _ = write!(
                        line,
                        "  (fuel={}, mem={} B)",
                        outcome.stats.fuel_used, outcome.stats.mem_peak
                    );
                }
                Ok(line)
            }
            Err(err) => Err(err.render(Some(&full_sources), RenderOptions::plain())),
        }
    }

    fn try_add_import(&mut self, line: &str) -> Result<String, String> {
        let text = self.compose_module(Some(line), None, "pub fn __repl_eval() {}\n");
        let sources = self.build_sources(&text)?;
        compile_with_sources(&sources, "repl", &CompileOptions::default())
            .map_err(|err| err.render(RenderOptions::plain()))?;
        self.imports.push(line.to_owned());
        Ok(format!("imported: {line}"))
    }

    fn try_add_decl(&mut self, item: &str) -> Result<String, String> {
        let text = self.compose_module(None, Some(item), "pub fn __repl_eval() {}\n");
        let sources = self.build_sources(&text)?;
        compile_with_sources(&sources, "repl", &CompileOptions::default())
            .map_err(|err| err.render(RenderOptions::plain()))?;
        self.decls.push(item.to_owned());
        Ok(String::from("defined"))
    }

    fn try_add_binding(&mut self, stmt: &str) -> Result<String, String> {
        let mut body = String::from("pub fn __repl_eval() {\n");
        for b in &self.bindings {
            let _ = writeln!(body, "    {b}");
        }
        let _ = writeln!(body, "    {stmt}");
        body.push_str("}\n");
        let text = self.compose_module(None, None, &body);
        let sources = self.build_sources(&text)?;
        let (program, full_sources) =
            compile_with_sources(&sources, "repl", &CompileOptions::default())
                .map_err(|err| err.render(RenderOptions::plain()))?;
        let linker: Linker<()> = Linker::new();
        let instance = linker.instantiate(&program).map_err(|e| e.to_string())?;
        let mut vm = Vm::new();
        match instance.call(&mut vm, &mut (), "__repl_eval", &[], self.limits) {
            Ok(outcome) => {
                self.bindings.push(stmt.to_owned());
                if self.show_fuel {
                    Ok(format!(
                        "bound  (fuel={}, mem={} B)",
                        outcome.stats.fuel_used, outcome.stats.mem_peak
                    ))
                } else {
                    Ok(String::from("bound"))
                }
            }
            Err(err) => Err(err.render(Some(&full_sources), RenderOptions::plain())),
        }
    }

    fn reach_of(&self, target: &str) -> Result<String, String> {
        let text = self.compose_module(None, None, "pub fn __repl_eval() {}\n");
        let sources = self.build_sources(&text)?;
        let (program, _) = compile_with_sources(&sources, "repl", &CompileOptions::default())
            .map_err(|err| err.render(RenderOptions::plain()))?;
        if let Some(caps) = export_reaches(&program, target) {
            return if caps.is_empty() {
                Ok(format!("{target}: pure"))
            } else {
                Ok(format!("{target}: {}", caps.join(", ")))
            };
        }
        let index = analyze(&sources, "repl", &CompileOptions::default());
        if let Some(module) = index.modules.iter().find(|m| m.module_name == "repl")
            && let Some(sym) = module.symbols.iter().find(|s| s.name == target)
        {
            return if sym.may_call.is_empty() {
                Ok(format!("{target}: pure"))
            } else {
                Ok(format!("{target}: {}", sym.may_call.join(", ")))
            };
        }
        Err(format!("unknown function `{target}`"))
    }

    fn load_file(&mut self, path: &str) -> Result<String, String> {
        let content = fs::read_to_string(path).map_err(|e| format!("cannot read `{path}`: {e}"))?;
        let mut new_imports = Vec::new();
        let mut new_decls = String::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("#!") {
                continue;
            }
            if trimmed.starts_with("import ") {
                new_imports.push(trimmed.to_owned());
            } else {
                new_decls.push_str(line);
                new_decls.push('\n');
            }
        }
        let saved_imports = self.imports.clone();
        let saved_decls = self.decls.clone();
        self.imports.extend(new_imports);
        if !new_decls.trim().is_empty() {
            self.decls.push(new_decls);
        }
        let text = self.compose_module(None, None, "pub fn __repl_eval() {}\n");
        let sources = self.build_sources(&text)?;
        if let Err(err) = compile_with_sources(&sources, "repl", &CompileOptions::default()) {
            self.imports = saved_imports;
            self.decls = saved_decls;
            return Err(err.render(RenderOptions::plain()));
        }
        Ok(format!("loaded `{path}`"))
    }
}

fn is_balanced(text: &str) -> bool {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' | '[' | '(' => depth = depth.saturating_add(1),
            '}' | ']' | ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    !in_string && depth <= 0
}

fn starts_with_keyword(text: &str, kw: &str) -> bool {
    text.strip_prefix(kw)
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

fn is_decl(text: &str) -> bool {
    let s = text.strip_prefix("pub ").map_or(text, str::trim_start);
    starts_with_keyword(s, "fn")
        || starts_with_keyword(s, "record")
        || starts_with_keyword(s, "enum")
        || starts_with_keyword(s, "type")
        || starts_with_keyword(s, "const")
        || starts_with_keyword(s, "extern")
}

fn read_libs(libs: &[Lib]) -> Result<Vec<(String, String)>, Failure> {
    let mut out = Vec::with_capacity(libs.len());
    for lib in libs {
        let text = fs::read_to_string(&lib.path).map_err(|e| {
            Failure::Error(format!(
                "cannot read library `{}` ({}): {e}",
                lib.name,
                lib.path.display()
            ))
        })?;
        out.push((lib.name.clone(), text));
    }
    Ok(out)
}

fn handle_meta(session: &mut Session, line: &str, out: &mut impl Write) -> io::Result<bool> {
    let (cmd, rest) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(c, r)| (c, r.trim()));
    match cmd {
        ":quit" | ":q" | ":exit" => return Ok(true),
        ":help" | ":h" => write!(out, "{REPL_HELP}")?,
        ":reset" | ":clear" => {
            session.imports.clear();
            session.decls.clear();
            session.bindings.clear();
            writeln!(out, "session cleared")?;
        }
        ":fuel" => {
            session.show_fuel = !session.show_fuel;
            writeln!(
                out,
                "fuel display: {}",
                if session.show_fuel { "on" } else { "off" }
            )?;
        }
        ":type" | ":t" => {
            if rest.is_empty() {
                writeln!(out, "usage: :type <expr>")?;
            } else {
                match session.infer_expr_type(rest) {
                    Ok(ty) => writeln!(out, "{ty}")?,
                    Err(err) => writeln!(out, "{err}")?,
                }
            }
        }
        ":reach" => {
            if rest.is_empty() {
                writeln!(out, "usage: :reach <fn>")?;
            } else {
                match session.reach_of(rest) {
                    Ok(msg) => writeln!(out, "{msg}")?,
                    Err(err) => writeln!(out, "error: {err}")?,
                }
            }
        }
        ":load" => {
            if rest.is_empty() {
                writeln!(out, "usage: :load <file.mr>")?;
            } else {
                match session.load_file(rest) {
                    Ok(msg) => writeln!(out, "{msg}")?,
                    Err(err) => writeln!(out, "{err}")?,
                }
            }
        }
        other => writeln!(out, "unknown command `{other}` (type :help for commands)")?,
    }
    Ok(false)
}

pub fn repl(args: &ReplArgs) -> Result<(), Failure> {
    let libs = read_libs(&args.libs)?;
    let limits = args.limits.resolve(Limits::default());
    let mut session = Session::new(libs, limits);

    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    let mut stdout = io::stdout();

    if interactive {
        let _ = writeln!(
            stdout,
            "Morrow {} REPL  (type :help for commands, :quit to exit)",
            env!("CARGO_PKG_VERSION")
        );
    }

    let mut buffer = String::new();
    let mut raw_line = String::new();

    loop {
        if interactive {
            let prompt = if buffer.is_empty() {
                "morrow> "
            } else {
                "...     "
            };
            let _ = write!(stdout, "{prompt}");
            let _ = stdout.flush();
        }
        raw_line.clear();
        let n = stdin
            .read_line(&mut raw_line)
            .map_err(|e| Failure::Error(format!("stdin error: {e}")))?;
        if n == 0 {
            if interactive {
                let _ = writeln!(stdout);
            }
            break;
        }
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();

        if buffer.is_empty() {
            if trimmed.is_empty() || trimmed.starts_with("//") {
                continue;
            }
            if trimmed.starts_with(':') {
                let quit = handle_meta(&mut session, trimmed, &mut stdout)
                    .map_err(|e| Failure::Error(format!("stdout error: {e}")))?;
                if quit {
                    break;
                }
                continue;
            }
        }

        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(line);
        if !is_balanced(&buffer) {
            continue;
        }

        let entry = buffer.trim().to_owned();
        buffer.clear();

        let result = if starts_with_keyword(&entry, "import") {
            session.try_add_import(&entry)
        } else if is_decl(&entry) {
            session.try_add_decl(&entry)
        } else if starts_with_keyword(&entry, "let") {
            session.try_add_binding(&entry)
        } else {
            session.eval_expr(&entry)
        };

        match result {
            Ok(msg) => {
                let _ = writeln!(stdout, "{msg}");
            }
            Err(err) => {
                let _ = writeln!(stdout, "{err}");
            }
        }
    }

    Ok(())
}
