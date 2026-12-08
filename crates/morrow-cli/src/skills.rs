//! Bundled AI agent skills (`morrow skills list|show|install`).
//!
//! Skills are embedded at compile time via `include_str!` so the `morrow` binary ships
//! self-contained guidance for writing `.mr` code, embedding Morrow in host languages,
//! and authoring typed configurations without network access or external dependencies.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use morrow_core::json::JsonWriter;
use morrow_core::sha256::sha256_hex;

use crate::args::{
    SkillsArgs, SkillsInstallArgs, SkillsInstallMode, SkillsListArgs, SkillsShowArgs,
};
use crate::report::{self, Failure};

const MARKER_LINE: &str = "morrow-skill: \"1\"";
const MANIFEST_FILE: &str = ".morrow-skill.sha256";

struct SkillFile {
    /// Relative path inside the skill directory, e.g. `"SKILL.md"` or `"references/rust.md"`.
    rel_path: &'static str,
    /// Optional shorthand alias for `morrow skills show <skill>/<alias>`.
    alias: Option<&'static str>,
    content: &'static str,
}

struct SkillDef {
    name: &'static str,
    description: &'static str,
    files: &'static [SkillFile],
}

const SKILLS: &[SkillDef] = &[
    SkillDef {
        name: "morrow-language",
        description: "Write, test, format, and debug Morrow (.mr) scripts, plugins, and standalone sys tools.",
        files: &[SkillFile {
            rel_path: "SKILL.md",
            alias: None,
            content: include_str!("../skills/morrow-language/SKILL.md"),
        }],
    },
    SkillDef {
        name: "morrow-embedding",
        description: "Embed Morrow in Rust, C ABI v1 (15 languages), or JS/TS WASM with stepped runs and replay.",
        files: &[
            SkillFile {
                rel_path: "SKILL.md",
                alias: None,
                content: include_str!("../skills/morrow-embedding/SKILL.md"),
            },
            SkillFile {
                rel_path: "references/rust.md",
                alias: Some("rust"),
                content: include_str!("../skills/morrow-embedding/references/rust.md"),
            },
            SkillFile {
                rel_path: "references/c-abi.md",
                alias: Some("c-abi"),
                content: include_str!("../skills/morrow-embedding/references/c-abi.md"),
            },
            SkillFile {
                rel_path: "references/wasm.md",
                alias: Some("wasm"),
                content: include_str!("../skills/morrow-embedding/references/wasm.md"),
            },
        ],
    },
    SkillDef {
        name: "morrow-config",
        description: "Author, validate, render, diff, and generate JSON Schema for typed Morrow configs.",
        files: &[SkillFile {
            rel_path: "SKILL.md",
            alias: None,
            content: include_str!("../skills/morrow-config/SKILL.md"),
        }],
    },
];

/// Installation directories written by `morrow skills install`.
/// Plain files (not symlinks) keep committed installs portable across Windows checkouts.
const TARGET_ROOTS: &[&str] = &[".agents/skills", ".claude/skills"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallState {
    Missing,
    Current,
    Outdated,
    Modified,
}

impl InstallState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Current => "current",
            Self::Outdated => "outdated",
            Self::Modified => "modified",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallAction {
    Installed,
    Updated,
    Unchanged,
    Missing,
    Outdated,
    Conflict,
}

impl InstallAction {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
            Self::Missing => "missing",
            Self::Outdated => "outdated",
            Self::Conflict => "conflict",
        }
    }
}

struct PathOutcome {
    skill: &'static str,
    path: PathBuf,
    action: InstallAction,
}

/// Dispatch `morrow skills list|show|install`.
pub fn skills(args: &SkillsArgs) -> Result<(), Failure> {
    match args {
        SkillsArgs::List(a) => run_list(a),
        SkillsArgs::Show(a) => run_show(a),
        SkillsArgs::Install(a) => run_install(a),
    }
}

fn resolve_base_dir(dir: Option<&Path>, user: bool) -> Result<PathBuf, Failure> {
    if let Some(custom) = dir {
        return Ok(custom.to_path_buf());
    }
    if user {
        return home_dir().ok_or_else(|| {
            Failure::Error(String::from(
                "cannot determine home directory for `--user`; pass `--dir <path>` instead",
            ))
        });
    }
    std::env::current_dir()
        .map_err(|err| Failure::Error(format!("cannot read current directory: {err}")))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

fn find_skill(name: &str) -> Option<&'static SkillDef> {
    SKILLS.iter().find(|s| s.name == name)
}

fn build_manifest(skill: &SkillDef) -> String {
    let mut out = String::new();
    for file in skill.files {
        let digest = sha256_hex(file.content.as_bytes());
        let _ = writeln!(out, "{digest}  {}", file.rel_path);
    }
    out
}

fn inspect_dir(skill: &SkillDef, dir: &Path) -> InstallState {
    if !dir.exists() {
        return InstallState::Missing;
    }
    let expected_manifest = build_manifest(skill);
    let mut all_match_current = true;
    for file in skill.files {
        let full = dir.join(file.rel_path);
        match fs::read_to_string(&full) {
            Ok(text) if text == file.content => {}
            _ => {
                all_match_current = false;
                break;
            }
        }
    }
    if all_match_current {
        let manifest_ok =
            fs::read_to_string(dir.join(MANIFEST_FILE)).is_ok_and(|text| text == expected_manifest);
        if manifest_ok {
            return InstallState::Current;
        }
    }

    // Check whether the directory was managed by an older Morrow release and untouched.
    let skill_md = fs::read_to_string(dir.join("SKILL.md")).ok();
    let has_marker = skill_md
        .as_deref()
        .is_some_and(|text| text.lines().any(|line| line.trim() == MARKER_LINE));
    if !has_marker {
        return InstallState::Modified;
    }

    if all_match_current {
        // Content matches current bundled bytes, only manifest missing/outdated.
        return InstallState::Outdated;
    }

    let Ok(manifest_text) = fs::read_to_string(dir.join(MANIFEST_FILE)) else {
        return InstallState::Modified;
    };
    let mut saw_entry = false;
    for line in manifest_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((recorded_hash, rel)) = trimmed.split_once("  ") else {
            return InstallState::Modified;
        };
        saw_entry = true;
        let Ok(bytes) = fs::read(dir.join(rel)) else {
            return InstallState::Modified;
        };
        if sha256_hex(&bytes) != recorded_hash {
            return InstallState::Modified;
        }
    }
    if saw_entry {
        InstallState::Outdated
    } else {
        InstallState::Modified
    }
}

fn combined_state(skill: &SkillDef, base: &Path) -> InstallState {
    let mut saw_missing = false;
    let mut saw_outdated = false;
    let mut saw_current = false;
    for root in TARGET_ROOTS {
        match inspect_dir(skill, &base.join(root).join(skill.name)) {
            InstallState::Modified => return InstallState::Modified,
            InstallState::Missing => saw_missing = true,
            InstallState::Outdated => saw_outdated = true,
            InstallState::Current => saw_current = true,
        }
    }
    if saw_outdated || (saw_missing && saw_current) {
        InstallState::Outdated
    } else if saw_missing {
        InstallState::Missing
    } else {
        InstallState::Current
    }
}

fn run_list(args: &SkillsListArgs) -> Result<(), Failure> {
    let base = resolve_base_dir(args.dir.as_deref(), args.user)?;
    if args.json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":true,\"base\":");
        w.push_str(&base.display().to_string());
        w.push_raw(",\"skills\":[");
        for (idx, skill) in SKILLS.iter().enumerate() {
            if idx > 0 {
                w.push_raw(",");
            }
            let state = combined_state(skill, &base);
            w.push_raw("{\"name\":");
            w.push_str(skill.name);
            w.push_raw(",\"description\":");
            w.push_str(skill.description);
            w.push_raw(",\"state\":");
            w.push_str(state.as_str());
            w.push_raw(",\"references\":[");
            let mut first_ref = true;
            for file in skill.files {
                if let Some(alias) = file.alias {
                    if !first_ref {
                        w.push_raw(",");
                    }
                    first_ref = false;
                    w.push_str(alias);
                }
            }
            w.push_raw("]}");
        }
        w.push_raw("],\"schema_version\":1}\n");
        return report::stdout(&w.into_string());
    }

    let mut out = String::new();
    for skill in SKILLS {
        let state = combined_state(skill, &base);
        let _ = writeln!(
            out,
            "{:<18} [{}]  {}",
            skill.name,
            state.as_str(),
            skill.description
        );
        let refs: Vec<&str> = skill.files.iter().filter_map(|f| f.alias).collect();
        if !refs.is_empty() {
            let _ = writeln!(out, "{:<18} references: {}", "", refs.join(", "));
        }
    }
    report::stdout(&out)
}

fn resolve_show_target(target: &str) -> Result<(&'static SkillDef, &'static SkillFile), Failure> {
    let (skill_name, ref_part) = match target.split_once('/') {
        Some((s, r)) => (s, Some(r)),
        None => (target, None),
    };
    let Some(skill) = find_skill(skill_name) else {
        let valid: Vec<&str> = SKILLS.iter().map(|s| s.name).collect();
        return Err(Failure::Error(format!(
            "unknown skill `{skill_name}` (available: {})",
            valid.join(", ")
        )));
    };
    let Some(ref_name) = ref_part else {
        return skill
            .files
            .first()
            .map(|f| (skill, f))
            .ok_or_else(|| Failure::Error(String::from("skill has no files")));
    };
    let trimmed = ref_name
        .strip_prefix("references/")
        .unwrap_or(ref_name)
        .strip_suffix(".md")
        .unwrap_or(ref_name);
    for file in skill.files {
        if file.rel_path == ref_name || file.alias == Some(trimmed) {
            return Ok((skill, file));
        }
    }
    let refs: Vec<&str> = skill.files.iter().filter_map(|f| f.alias).collect();
    if refs.is_empty() {
        Err(Failure::Error(format!(
            "skill `{skill_name}` has no references"
        )))
    } else {
        Err(Failure::Error(format!(
            "unknown reference `{ref_name}` for `{skill_name}` (available: {})",
            refs.join(", ")
        )))
    }
}

fn run_show(args: &SkillsShowArgs) -> Result<(), Failure> {
    let (skill, file) = resolve_show_target(&args.target)?;
    if args.json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":true,\"name\":");
        w.push_str(skill.name);
        w.push_raw(",\"path\":");
        w.push_str(file.rel_path);
        w.push_raw(",\"content\":");
        w.push_str(file.content);
        w.push_raw(",\"schema_version\":1}\n");
        return report::stdout(&w.into_string());
    }
    report::stdout(file.content)
}

fn write_skill_dir(skill: &SkillDef, dir: &Path) -> Result<(), Failure> {
    fs::create_dir_all(dir).map_err(|err| {
        Failure::Error(format!(
            "cannot create directory `{}`: {err}",
            dir.display()
        ))
    })?;
    for file in skill.files {
        let full = dir.join(file.rel_path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                Failure::Error(format!(
                    "cannot create directory `{}`: {err}",
                    parent.display()
                ))
            })?;
        }
        fs::write(&full, file.content)
            .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", full.display())))?;
    }
    let manifest = build_manifest(skill);
    let manifest_path = dir.join(MANIFEST_FILE);
    fs::write(&manifest_path, manifest).map_err(|err| {
        Failure::Error(format!("cannot write `{}`: {err}", manifest_path.display()))
    })?;
    Ok(())
}

fn select_skills(names: &[String]) -> Result<Vec<&'static SkillDef>, Failure> {
    if names.is_empty() {
        return Ok(SKILLS.iter().collect());
    }
    let mut selected = Vec::with_capacity(names.len());
    for name in names {
        let Some(skill) = find_skill(name) else {
            let valid: Vec<&str> = SKILLS.iter().map(|s| s.name).collect();
            return Err(Failure::Error(format!(
                "unknown skill `{name}` (available: {})",
                valid.join(", ")
            )));
        };
        if !selected.iter().any(|s: &&SkillDef| s.name == skill.name) {
            selected.push(skill);
        }
    }
    Ok(selected)
}

fn plan_install_action(
    skill: &SkillDef,
    dir: &Path,
    mode: SkillsInstallMode,
) -> Result<(InstallAction, bool), Failure> {
    let state = inspect_dir(skill, dir);
    match mode {
        SkillsInstallMode::Check => Ok(match state {
            InstallState::Current => (InstallAction::Unchanged, false),
            InstallState::Missing => (InstallAction::Missing, true),
            InstallState::Outdated => (InstallAction::Outdated, true),
            InstallState::Modified => (InstallAction::Conflict, true),
        }),
        SkillsInstallMode::DryRun { force } => Ok(match state {
            InstallState::Current => (InstallAction::Unchanged, false),
            InstallState::Missing => (InstallAction::Installed, false),
            InstallState::Outdated => (InstallAction::Updated, false),
            InstallState::Modified if force => (InstallAction::Updated, false),
            InstallState::Modified => (InstallAction::Conflict, true),
        }),
        SkillsInstallMode::Apply { force } => match state {
            InstallState::Current => Ok((InstallAction::Unchanged, false)),
            InstallState::Missing => {
                write_skill_dir(skill, dir)?;
                Ok((InstallAction::Installed, false))
            }
            InstallState::Outdated => {
                write_skill_dir(skill, dir)?;
                Ok((InstallAction::Updated, false))
            }
            InstallState::Modified if force => {
                write_skill_dir(skill, dir)?;
                Ok((InstallAction::Updated, false))
            }
            InstallState::Modified => Ok((InstallAction::Conflict, true)),
        },
    }
}

fn render_install_outcomes(
    outcomes: &[PathOutcome],
    mode: SkillsInstallMode,
    json: bool,
    had_problem: bool,
) -> Result<(), Failure> {
    let is_check = matches!(mode, SkillsInstallMode::Check);
    let is_dry_run = matches!(mode, SkillsInstallMode::DryRun { .. });
    if json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":");
        w.push_raw(if had_problem { "false" } else { "true" });
        w.push_raw(",\"check\":");
        w.push_raw(if is_check { "true" } else { "false" });
        w.push_raw(",\"dry_run\":");
        w.push_raw(if is_dry_run { "true" } else { "false" });
        w.push_raw(",\"results\":[");
        for (idx, item) in outcomes.iter().enumerate() {
            if idx > 0 {
                w.push_raw(",");
            }
            w.push_raw("{\"skill\":");
            w.push_str(item.skill);
            w.push_raw(",\"path\":");
            w.push_str(&item.path.display().to_string());
            w.push_raw(",\"status\":");
            w.push_str(item.action.as_str());
            w.push_raw("}");
        }
        w.push_raw("],\"schema_version\":1}\n");
        return report::stdout(&w.into_string());
    }

    let mut out = String::new();
    for item in outcomes {
        let prefix = if is_dry_run { "dry-run " } else { "" };
        let _ = writeln!(
            out,
            "{prefix}{:<10} {} ({})",
            item.action.as_str(),
            item.path.display(),
            item.skill
        );
    }
    if had_problem && !is_check {
        let _ = writeln!(
            out,
            "hint: modified or foreign skill directories were skipped; pass `--force` to overwrite"
        );
    }
    report::stdout(&out)
}

fn run_install(args: &SkillsInstallArgs) -> Result<(), Failure> {
    let base = resolve_base_dir(args.dir.as_deref(), args.user)?;
    let selected = select_skills(&args.names)?;
    let mut outcomes = Vec::with_capacity(selected.len().saturating_mul(TARGET_ROOTS.len()));
    let mut had_problem = false;

    for skill in selected {
        for root in TARGET_ROOTS {
            let dir = base.join(root).join(skill.name);
            let (action, problem) = plan_install_action(skill, &dir, args.mode)?;
            if problem {
                had_problem = true;
            }
            outcomes.push(PathOutcome {
                skill: skill.name,
                path: dir,
                action,
            });
        }
    }

    render_install_outcomes(&outcomes, args.mode, args.json, had_problem)?;
    if had_problem {
        Err(Failure::Reported)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use morrow::{
        CompileLimits, CompileOptions, Limits, SourceSet, compile_with_sources, run_tests,
    };

    fn extract_morrow_blocks(markdown: &str) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut inside = false;
        let mut current = String::new();
        for line in markdown.lines() {
            if !inside {
                if line.trim() == "```morrow" {
                    inside = true;
                    current.clear();
                }
            } else if line.trim() == "```" {
                inside = false;
                blocks.push(std::mem::take(&mut current));
            } else {
                current.push_str(line);
                current.push('\n');
            }
        }
        blocks
    }

    #[test]
    fn every_morrow_code_fence_in_bundled_skills_compiles_and_passes_tests() {
        let mut checked = 0usize;
        for skill in SKILLS {
            for file in skill.files {
                assert!(
                    !file.content.contains('\u{2014}'),
                    "em-dash found in {}/{}",
                    skill.name,
                    file.rel_path
                );
                for (idx, block) in extract_morrow_blocks(file.content).into_iter().enumerate() {
                    checked += 1;
                    let mut sources = SourceSet::new();
                    sources.add("skill_example", &block).unwrap();
                    let check_res =
                        morrow::check(&sources, "skill_example", &CompileLimits::default());
                    assert!(
                        check_res.is_ok(),
                        "skill {}/{} morrow block #{} failed check: {:?}",
                        skill.name,
                        file.rel_path,
                        idx,
                        check_res
                    );
                    if block.contains("test \"") {
                        let opts = CompileOptions {
                            include_tests: true,
                            ..CompileOptions::default()
                        };
                        let (program, _) =
                            compile_with_sources(&sources, "skill_example", &opts).unwrap();
                        let report = run_tests(&program, Limits::default());
                        assert!(
                            !report.results.is_empty(),
                            "expected embedded tests in {}/{}",
                            skill.name,
                            file.rel_path
                        );
                        for case in &report.results {
                            assert!(
                                case.passed,
                                "skill {}/{} test `{}` failed: {:?}",
                                skill.name, file.rel_path, case.name, case.trap
                            );
                        }
                    }
                }
            }
        }
        assert!(checked >= 3, "expected at least 3 verified morrow blocks");
    }

    #[test]
    fn install_is_idempotent_checks_drift_and_protects_edits() {
        let tmp = std::env::temp_dir().join(format!("morrow-skills-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        // Install all skills.
        let install_args = SkillsInstallArgs {
            names: Vec::new(),
            dir: Some(tmp.clone()),
            user: false,
            mode: SkillsInstallMode::Apply { force: false },
            json: false,
        };
        run_install(&install_args).unwrap();

        // Check passes immediately after install.
        let mut check_args = install_args.clone();
        check_args.mode = SkillsInstallMode::Check;
        run_install(&check_args).unwrap();

        // Every skill reports `Current`.
        for skill in SKILLS {
            assert_eq!(combined_state(skill, &tmp), InstallState::Current);
        }

        // User edit triggers conflict without `--force`.
        let edited = tmp.join(".agents/skills/morrow-language/SKILL.md");
        fs::write(&edited, "custom user edits\n").unwrap();
        assert_eq!(
            combined_state(find_skill("morrow-language").unwrap(), &tmp),
            InstallState::Modified
        );
        assert!(run_install(&check_args).is_err());
        assert!(run_install(&install_args).is_err());

        // `--force` overwrites and restores clean state.
        let mut force_args = install_args;
        force_args.mode = SkillsInstallMode::Apply { force: true };
        run_install(&force_args).unwrap();
        run_install(&check_args).unwrap();

        // `show` resolves both skill roots and reference aliases.
        let (skill, file) = resolve_show_target("morrow-embedding/rust").unwrap();
        assert_eq!(skill.name, "morrow-embedding");
        assert_eq!(file.rel_path, "references/rust.md");

        let _ = fs::remove_dir_all(&tmp);
    }
}
