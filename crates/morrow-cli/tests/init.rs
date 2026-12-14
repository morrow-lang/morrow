//! End-to-end tests of `morrow init` on the real binary: the file plan, `--dry-run`, `--json`,
//! overwrite protection, every `(host, template)` scaffold, the CLI workflow each README
//! promises, and a `cargo test` of the generated Rust hosts against this workspace's `morrow`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HOSTS: [(&str, &str); 4] = [
    ("rust", "src/bindings.rs"),
    ("go", "bindings/bindings.go"),
    ("typescript", "src/bindings.ts"),
    ("python", "src/bindings.py"),
];
const TEMPLATES: [&str; 3] = ["plugin", "rules", "agent"];

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-cli-init")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn morrow binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[track_caller]
fn assert_exit(out: &Output, code: i32) {
    assert_eq!(
        out.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        stdout(out),
        stderr(out)
    );
}

/// Scaffold `(host, template)` into `<parent>/<name>` and return the project directory.
fn scaffold(parent: &Path, host: &str, template: &str, name: &str) -> PathBuf {
    let out = morrow_in(
        parent,
        &["init", "--host", host, "--template", template, name],
    );
    assert_exit(&out, 0);
    parent.join(name)
}

/// Every file under `dir`, relative and sorted.
fn files_under(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn dry_run_lists_the_plan_and_writes_nothing() {
    let dir = scratch("dry_run");
    let out = morrow_in(&dir, &["init", "--host", "rust", "--dry-run", "demo"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.starts_with("Would create the rust plugin project `demo` in demo:\n"),
        "{text}"
    );
    for path in [
        "morrow.toml",
        "interfaces/host.mr",
        "plugins/sample.mr",
        "src/bindings.rs",
        "src/main.rs",
        "Cargo.toml",
        "permissions.reach.json",
        "traces/sample.json",
        "README.md",
    ] {
        assert!(text.contains(&format!("\n  {path}\n")), "{path}: {text}");
    }
    assert!(text.contains("Nothing was written (--dry-run)."), "{text}");
    assert!(!dir.join("demo").exists());
    assert!(fs::read_dir(&dir).unwrap().next().is_none());
}

#[test]
fn json_reports_the_plan() {
    let dir = scratch("json");
    let out = morrow_in(
        &dir,
        &[
            "init",
            "--host",
            "ts",
            "--template",
            "agent",
            "--name",
            "bot",
            "--json",
        ],
    );
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(
        json.starts_with(
            "{\"ok\":true,\"host\":\"typescript\",\"template\":\"agent\",\"name\":\"bot\",\
             \"dir\":\"bot\",\"dry_run\":false,\"files\":[{\"path\":\"morrow.toml\",\"bytes\":"
        ),
        "{json}"
    );
    assert!(json.ends_with("}]}\n"), "{json}");
    let written = files_under(&dir.join("bot"));
    for path in &written {
        let size = fs::metadata(dir.join("bot").join(path)).unwrap().len();
        assert!(
            json.contains(&format!("{{\"path\":\"{path}\",\"bytes\":{size}}}")),
            "{path} ({size} bytes) missing from {json}"
        );
    }
    assert_eq!(json.matches("\"path\":").count(), written.len(), "{json}");

    let out = morrow_in(
        &dir,
        &["init", "--host", "py", "--dry-run", "--json", "dry"],
    );
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(json.contains("\"host\":\"python\""), "{json}");
    assert!(json.contains("\"dry_run\":true"), "{json}");
    assert!(json.contains("{\"path\":\"src/bindings.py\""), "{json}");
    assert!(!dir.join("dry").exists());
}

#[test]
fn refuses_to_overwrite_without_force() {
    let dir = scratch("force");
    let project = scaffold(&dir, "go", "plugin", "app");
    let manifest = project.join("morrow.toml");
    fs::write(&manifest, "# edited by hand\n").unwrap();

    for extra in [&[][..], &["--dry-run"][..], &["--json"][..]] {
        let mut args = vec!["init", "--host", "go", "app"];
        args.extend_from_slice(extra);
        let out = morrow_in(&dir, &args);
        assert_exit(&out, 1);
        let report = format!("{}{}", stdout(&out), stderr(&out));
        assert!(report.contains("already contains"), "{report}");
        assert!(report.contains("`morrow.toml`"), "{report}");
        assert!(report.contains("--force"), "{report}");
    }
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "# edited by hand\n");

    let out = morrow_in(&dir, &["init", "--host", "go", "--force", "app"]);
    assert_exit(&out, 0);
    assert!(
        fs::read_to_string(&manifest)
            .unwrap()
            .contains("host = \"interfaces/host.mr\""),
    );
}

#[test]
fn cargo_cannot_discover_unfilled_manifests_in_git_dependencies() {
    let templates = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/init/templates");
    for path in files_under(&templates) {
        assert!(
            !path.ends_with("Cargo.toml"),
            "Cargo scans Git dependencies for manifests, including {path}"
        );
    }
}

#[test]
fn directory_and_name_defaults() {
    let dir = scratch("defaults");
    // No directory and no name: the current directory, named `morrow-plugin`.
    let here = dir.join("here");
    fs::create_dir_all(&here).unwrap();
    assert_exit(&morrow_in(&here, &["init", "--host", "rust"]), 0);
    let cargo = fs::read_to_string(here.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("name = \"morrow-plugin\""), "{cargo}");

    // `--name` alone writes into `./<name>`.
    assert_exit(
        &morrow_in(&dir, &["init", "--host", "go", "--name", "Shop"]),
        0,
    );
    let go_mod = fs::read_to_string(dir.join("Shop/go.mod")).unwrap();
    assert_eq!(go_mod.lines().next(), Some("module shop"), "{go_mod}");
    let go_require = format!(
        "require github.com/morrow-lang/morrow/go v{}",
        env!("CARGO_PKG_VERSION")
    );
    assert!(go_mod.contains(&go_require), "{go_mod}");
    assert!(
        fs::read_to_string(dir.join("Shop/main.go"))
            .unwrap()
            .contains("\"shop/bindings\""),
    );

    // A directory alone names the project after it.
    assert_exit(
        &morrow_in(&dir, &["init", "--host", "ts", "nested/my-app"]),
        0,
    );
    let package = fs::read_to_string(dir.join("nested/my-app/package.json")).unwrap();
    assert!(package.contains("\"name\": \"my-app\""), "{package}");

    // Usage errors exit 2.
    for args in [
        &["init"][..],
        &["init", "--host", "cobol"],
        &["init", "--host", "rust", "--template", "game"],
        &["init", "--host", "rust", "--name", "9lives"],
        &["init", "--host", "rust", "a", "b"],
    ] {
        let out = morrow_in(&dir, args);
        assert_exit(&out, 2);
        assert!(stderr(&out).contains("morrow init"), "{}", stderr(&out));
    }
}

#[test]
fn every_host_and_template_scaffolds_a_complete_project() {
    let dir = scratch("matrix");
    for (host, bindings) in HOSTS {
        for template in TEMPLATES {
            let name = format!("{host}-{template}");
            let project = scaffold(&dir, host, template, &name);
            let files = files_under(&project);
            let app: &[&str] = match host {
                "rust" => &["Cargo.toml", "src/main.rs"],
                "go" => &["go.mod", "main.go"],
                "typescript" => &["package.json", "tsconfig.json", "src/index.ts"],
                _ => &["pyproject.toml", "main.py"],
            };
            for path in [
                "morrow.toml",
                "interfaces/host.mr",
                "plugins/sample.mr",
                bindings,
                "permissions.reach.json",
                "traces/sample.json",
                "README.md",
                ".gitignore",
            ]
            .iter()
            .chain(app)
            {
                assert!(
                    files.contains(&(*path).to_owned()),
                    "{name}: no {path} in {files:?}"
                );
            }
            for file in &files {
                let text = fs::read_to_string(project.join(file)).unwrap();
                assert!(!text.contains("@@HOST"), "{name}/{file}: unfilled marker");
                assert!(!text.contains("{{name}}"), "{name}/{file}: unfilled name");
                assert!(
                    !text.contains("{{package}}"),
                    "{name}/{file}: unfilled package"
                );
            }

            let readme = fs::read_to_string(project.join("README.md")).unwrap();
            let version = env!("CARGO_PKG_VERSION");
            assert!(readme.contains("morrow replay plugins/sample.mr traces/latest.json"));
            if host == "python" {
                let install = format!("releases/expanded_assets/v{version} morrow=={version}");
                assert!(readme.contains(&install), "{name}: missing {install}");
                let manifest = fs::read_to_string(project.join("pyproject.toml")).unwrap();
                assert!(manifest.contains(&format!("\"morrow=={version}\"")));
            }

            if host == "typescript" {
                let manifest = fs::read_to_string(project.join("package.json")).unwrap();
                let url = format!(
                    "https://github.com/morrow-lang/morrow/releases/download/v{version}/morrow-lang-morrow-{version}.tgz"
                );
                assert!(manifest.contains(&format!("\"@morrow-lang/morrow\": \"{url}\"")));
                assert!(readme.contains("\nnpm install\n"));
            }

            if host == "go" {
                for flag in [
                    "CGO_CFLAGS=-I/path/to/morrow/c/include",
                    "CGO_LDFLAGS=/path/to/morrow/target/release/libmorrow_ffi.a",
                    "GOFLAGS=-tags=morrow_external",
                ] {
                    assert!(readme.contains(flag), "{name}: missing {flag}");
                }
            }

            // The bindings are exactly what `morrow bindgen` writes for the interface.
            let lang = if host == "typescript" { "ts" } else { host };
            let mut args = vec!["bindgen", "--lang", lang];
            if host == "go" {
                args.extend(["--package", "bindings"]);
            }
            args.extend([
                "--interface",
                "host=interfaces/host.mr",
                "--check",
                bindings,
            ]);
            assert_exit(&morrow_in(&project, &args), 0);

            // The baseline is what `morrow reach --json` reports for the sample plugin.
            let reach = morrow_in(&project, &["reach", "--json", "plugins/sample.mr"]);
            assert_exit(&reach, 0);
            assert_eq!(
                stdout(&reach),
                fs::read_to_string(project.join("permissions.reach.json")).unwrap(),
                "{name}"
            );

            // The Morrow sources are canonically formatted.
            for file in ["interfaces/host.mr", "plugins/sample.mr"] {
                assert_exit(&morrow_in(&project, &["fmt", "--check", file]), 0);
            }
        }
    }
}

/// The traces each template records, besides `traces/sample.json`.
fn traces_of(template: &str) -> &'static [&'static str] {
    match template {
        "plugin" => &["sample.json"],
        "rules" => &["sample.json", "order-1002.json"],
        _ => &["sample.json", "urgent.json"],
    }
}

#[test]
fn every_template_passes_the_readme_workflow() {
    let dir = scratch("workflow");
    for template in TEMPLATES {
        let project = scaffold(&dir, "python", template, template);
        let run = |args: &[&str]| {
            let out = morrow_in(&project, args);
            assert_exit(&out, 0);
            stdout(&out)
        };

        let check = run(&["check", "plugins/sample.mr"]);
        assert_eq!(check, "ok: sample (2 modules)\n", "{template}");

        let test = run(&["test", "plugins/sample.mr"]);
        assert!(
            test.ends_with("test result: ok. 4 passed; 0 failed\n"),
            "{template}: {test}"
        );

        let reach = run(&["reach", "plugins/sample.mr"]);
        let expected = match template {
            "plugin" => "complete: host.env, host.git_branches\n",
            "rules" => "quote: (no host functions)\nprice: host.audit, host.coupon_percent\n",
            _ => "triage: host.latest_order, host.post_note, host.post_reply, host.read_ticket\n",
        };
        assert_eq!(reach, expected, "{template}");

        let traces = traces_of(template);
        let mut expected: Vec<String> = traces.iter().map(|t| (*t).to_owned()).collect();
        expected.sort();
        assert_eq!(files_under(&project.join("traces")), expected, "{template}");
        for trace in traces {
            let path = format!("traces/{trace}");
            let replay = run(&["replay", "plugins/sample.mr", &path]);
            assert!(
                replay.starts_with("replay ok: "),
                "{template} {trace}: {replay}"
            );
            let json = run(&["replay", "--json", "plugins/sample.mr", &path]);
            assert!(json.contains("\"ok\":true"), "{template} {trace}: {json}");
        }

        // `--debug` with the flag after the operands, as the task's README form spells it.
        let out = Command::new(env!("CARGO_BIN_EXE_morrow"))
            .args([
                "replay",
                "plugins/sample.mr",
                "traces/sample.json",
                "--debug",
            ])
            .current_dir(&project)
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_exit(&out, 0);
        assert!(
            stdout(&out).starts_with("morrow debugger: replaying"),
            "{template}: {}",
            stdout(&out)
        );

        let impact = run(&[
            "impact",
            "--against",
            "traces/",
            "--baseline",
            "permissions.reach.json",
            "--fail-on",
            "any",
            "plugins/sample.mr",
        ]);
        let count = traces.len();
        let noun = if count == 1 {
            "execution"
        } else {
            "executions"
        };
        assert_eq!(
            impact,
            format!(
                "  {count} recorded {noun} replayed offline\n  0 changed behavior\n  \
                 0 additional permissions required\n"
            ),
            "{template}"
        );
    }
}

#[test]
fn impact_catches_a_changed_plugin() {
    let dir = scratch("impact");
    let project = scaffold(&dir, "rust", "rules", "rules");
    let sample = project.join("plugins/sample.mr");
    let rules = fs::read_to_string(&sample).unwrap();
    let changed = rules.replace("host.Tier::Platinum => 10,", "host.Tier::Platinum => 15,");
    let changed = changed.replace("host.Tier::Gold => 5,", "host.Tier::Gold => 25,");
    assert_ne!(changed, rules);
    fs::write(&sample, changed).unwrap();
    let out = morrow_in(
        &project,
        &[
            "impact",
            "--against",
            "traces/",
            "--baseline",
            "permissions.reach.json",
            "plugins/sample.mr",
        ],
    );
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("1 changed behavior"), "{text}");
    assert!(text.contains("0 additional permissions required"), "{text}");
}

/// `cargo test` of every generated Rust host, linked against this workspace's `morrow-lang` crate
/// so it builds offline.
#[test]
fn generated_rust_hosts_compile_and_pass_their_tests() {
    let dir = scratch("cargo");
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let morrow_crate = workspace.join("crates/morrow");
    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("morrow-cli-init-cargo-target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| String::from("cargo"));
    for template in TEMPLATES {
        let project = scaffold(&dir, "rust", template, &format!("rust-{template}"));
        let manifest = project.join("Cargo.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        let mut release = env!("CARGO_PKG_VERSION").split('.');
        let version = format!(
            "morrow-lang = \"{}.{}\"",
            release.next().unwrap(),
            release.next().unwrap()
        );
        assert!(text.contains(&version), "{text}");
        let patched = text.replace(
            &version,
            &format!(
                "morrow-lang = {{ path = {:?} }}",
                morrow_crate.display().to_string()
            ),
        );
        // The scratch directory sits inside this workspace; keep the project out of it.
        fs::write(&manifest, format!("{patched}\n[workspace]\n")).unwrap();

        let out = Command::new(&cargo)
            .args(["test", "--offline", "--quiet"])
            .current_dir(&project)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env_remove("RUSTFLAGS")
            .output()
            .unwrap();
        assert_exit(&out, 0);
        let text = stdout(&out);
        assert!(text.contains("test result: ok."), "{template}: {text}");
        assert!(
            !stderr(&out).contains("warning:"),
            "{template}: {}",
            stderr(&out)
        );

        let out = Command::new(&cargo)
            .args(["run", "--offline", "--quiet"])
            .current_dir(&project)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env_remove("RUSTFLAGS")
            .output()
            .unwrap();
        assert_exit(&out, 0);
        assert!(
            stdout(&out).contains("loaded plugins/sample.mr as generation 1"),
            "{template}: {}",
            stdout(&out)
        );
        let replay = morrow_in(
            &project,
            &["replay", "plugins/sample.mr", "traces/latest.json"],
        );
        assert_exit(&replay, 0);
    }
}

/// The rules README's suggested edit must be one that `compare` and `impact` both detect, with
/// the outcomes the README describes.
#[test]
fn rules_readme_example_edit_is_caught_by_compare_and_impact() {
    let dir = scratch("rules-readme-example");
    let project = scaffold(&dir, "rust", "rules", "rules");
    let readme = fs::read_to_string(project.join("README.md")).unwrap();
    assert!(readme.contains("set SHIPPING_CENTS to 595"), "{readme}");
    assert!(readme.contains("`2 changed behavior`"), "{readme}");

    let rules = fs::read_to_string(project.join("plugins/sample.mr")).unwrap();
    let next = rules.replace("const SHIPPING_CENTS = 495", "const SHIPPING_CENTS = 595");
    assert_ne!(next, rules);
    fs::write(project.join("plugins/next.mr"), next).unwrap();

    let out = morrow_in(
        &project,
        &[
            "compare",
            "--fn",
            "quote",
            "plugins/sample.mr",
            "plugins/next.mr",
        ],
    );
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("shipping: 495, total: 495"), "{text}");
    assert!(text.contains("shipping: 595, total: 595"), "{text}");

    let out = morrow_in(
        &project,
        &[
            "impact",
            "--against",
            "traces/",
            "--baseline",
            "permissions.reach.json",
            "plugins/next.mr",
        ],
    );
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("2 changed behavior"), "{text}");
    assert!(text.contains("0 additional permissions required"), "{text}");
    assert!(text.contains("host.audit arg0 changed"), "{text}");
    assert!(text.contains("+ result.shipping: 595"), "{text}");
    assert!(text.contains("+ result.total: 2495"), "{text}");
    assert!(
        text.contains("uncertain: follows an earlier changed call"),
        "{text}"
    );
}

#[test]
fn wider_compare_finds_a_discount_change_that_recorded_coupons_mask() {
    let dir = scratch("rules-readme-coupon");
    let project = scaffold(&dir, "rust", "rules", "rules");
    let readme = fs::read_to_string(project.join("README.md")).unwrap();
    assert!(readme.contains("--cases 4096"), "{readme}");
    let rules = fs::read_to_string(project.join("plugins/sample.mr")).unwrap();
    let next = rules.replace("host.Tier::Gold => 5", "host.Tier::Gold => 8");
    fs::write(project.join("plugins/next.mr"), next).unwrap();
    let impact = morrow_in(
        &project,
        &[
            "impact",
            "--against",
            "traces/",
            "--baseline",
            "permissions.reach.json",
            "plugins/next.mr",
        ],
    );
    assert_exit(&impact, 0);
    assert!(stdout(&impact).contains("0 changed behavior"));
    let compared = morrow_in(
        &project,
        &[
            "compare",
            "--fn",
            "quote",
            "--cases",
            "4096",
            "plugins/sample.mr",
            "plugins/next.mr",
        ],
    );
    assert_exit(&compared, 1);
    let text = stdout(&compared);
    assert!(text.contains("host.Tier::Gold"), "{text}");
    assert!(text.contains("coupon: None"), "{text}");
}

/// The agent README's suggested reply-text edit fails the sample test and shows up in impact,
/// as the README says.
#[test]
fn agent_readme_example_edit_is_caught_by_test_and_impact() {
    let dir = scratch("agent-readme-example");
    let project = scaffold(&dir, "rust", "agent", "agent");
    let readme = fs::read_to_string(project.join("README.md")).unwrap();
    assert!(
        readme.contains("Changing the reply text fails `morrow test`"),
        "{readme}"
    );
    let sample = project.join("plugins/sample.mr");
    let agent = fs::read_to_string(&sample).unwrap();
    let changed = agent.replace("body: \"Hi! \" + update", "body: \"Hello! \" + update");
    assert_ne!(changed, agent);
    fs::write(project.join("plugins/next.mr"), changed).unwrap();

    let out = morrow_in(&project, &["test", "plugins/next.mr"]);
    assert_exit(&out, 1);
    let out = morrow_in(
        &project,
        &[
            "impact",
            "--against",
            "traces/",
            "--baseline",
            "permissions.reach.json",
            "plugins/next.mr",
        ],
    );
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("1 changed behavior"), "{text}");
    assert!(text.contains("host.post_reply body changed"), "{text}");
    let debug = morrow_in(
        &project,
        &[
            "replay",
            "--debug",
            "plugins/sample.mr",
            "traces/urgent.json",
        ],
    );
    assert_exit(&debug, 0);
}
