//! `morrow interface`: generate a `.mr` host interface offline from a captured MCP
//! `tools/list` result or a JSON Schema document.

use std::fs;
use std::path::Path;

use morrow::{
    GeneratedInterface, McpOptions, ReturnStyle, SchemaOptions, interface_from_json_schema,
    interface_from_mcp,
};

use crate::args::{InterfaceArgs, InterfaceFrom};
use crate::report::{self, Failure};

pub fn interface(args: &InterfaceArgs) -> Result<(), Failure> {
    let input = fs::read_to_string(&args.input)
        .map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", args.input.display())))?;
    let source_name = args
        .input
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let generated = match args.from {
        InterfaceFrom::Mcp => interface_from_mcp(
            &input,
            &McpOptions {
                returns: if args.direct {
                    ReturnStyle::Direct
                } else {
                    ReturnStyle::Result
                },
                expect: args.expect.clone(),
                source_name,
            },
        ),
        InterfaceFrom::JsonSchema => interface_from_json_schema(
            &input,
            &SchemaOptions {
                root_name: args.name.clone(),
                source_name,
            },
        ),
    };
    let generated = match generated {
        Ok(generated) => generated,
        Err(err) => {
            if args.json {
                report::stdout(&format!("{}\n", err.to_json()))?;
            } else {
                let at = if err.pointer.is_empty() {
                    String::from("the document root")
                } else {
                    format!("JSON pointer `{}`", err.pointer)
                };
                report::stderr(&format!(
                    "error: {}\n  --> {} at {at}\n",
                    err.message,
                    args.input.display()
                ));
            }
            return Err(Failure::Reported);
        }
    };
    if !args.json {
        for warning in &generated.warnings {
            report::stderr(&format!(
                "warning: {}\n  --> {} at JSON pointer `{}`\n",
                warning.message,
                args.input.display(),
                warning.pointer
            ));
        }
    }
    if let Some(path) = &args.check {
        check_output(path, &generated, args)?;
        if args.json {
            report::stdout(&format!("{}\n", generated.report_json(false)))?;
        }
        return Ok(());
    }
    if let Some(path) = &args.out {
        write_output(path, &generated.source)?;
        if args.json {
            report::stdout(&format!("{}\n", generated.report_json(false)))?;
        }
        return Ok(());
    }
    if args.json {
        report::stdout(&format!("{}\n", generated.report_json(true)))
    } else {
        report::stdout(&generated.source)
    }
}

/// `--check <path>`: succeed when `path` already holds exactly the generated interface.
fn check_output(
    path: &Path,
    generated: &GeneratedInterface,
    args: &InterfaceArgs,
) -> Result<(), Failure> {
    let existing = fs::read_to_string(path)
        .map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", path.display())))?;
    if existing == generated.source {
        return Ok(());
    }
    let line = existing
        .lines()
        .zip(generated.source.lines())
        .position(|(old, new)| old != new)
        .unwrap_or_else(|| {
            existing
                .lines()
                .count()
                .min(generated.source.lines().count())
        })
        .saturating_add(1);
    Err(Failure::Error(format!(
        "`{}` is out of date: it differs from the interface generated from `{}` (first \
         difference on line {line}); regenerate it with `morrow interface {}` and `--out` \
         instead of `--check`",
        path.display(),
        args.input.display(),
        args.from.command(),
    )))
}

fn write_output(path: &Path, text: &str) -> Result<(), Failure> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            Failure::Error(format!("cannot create `{}`: {err}", parent.display()))
        })?;
    }
    fs::write(path, text)
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))
}
