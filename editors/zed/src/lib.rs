//! Zed extension for Morrow: starts the `morrow lsp` language server.
//!
//! Zed reads the grammar and queries from `extension.toml` and
//! `languages/morrow/`; this crate only tells Zed how to launch the server.
//!
//! The binary is resolved in this order:
//!
//! 1. `lsp.morrow.binary.path` in Zed settings.
//! 2. `morrow` on the worktree's `PATH`.
//!
//! Arguments default to `["lsp"]` and can be replaced with
//! `lsp.morrow.binary.arguments`.

use zed_extension_api::{self as zed, LanguageServerId, Result, serde_json, settings::LspSettings};

const BINARY_NAME: &str = "morrow";
const DEFAULT_ARGS: &[&str] = &["lsp"];

struct MorrowExtension;

impl MorrowExtension {
    fn settings(language_server_id: &LanguageServerId, worktree: &zed::Worktree) -> LspSettings {
        LspSettings::for_worktree(language_server_id.as_ref(), worktree).unwrap_or_default()
    }
}

impl zed::Extension for MorrowExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let binary = Self::settings(language_server_id, worktree).binary;
        let configured_path = binary.as_ref().and_then(|b| b.path.clone());
        let command = configured_path
            .or_else(|| worktree.which(BINARY_NAME))
            .ok_or_else(|| {
                format!(
                    "`{BINARY_NAME}` was not found on PATH. Install it with \
                     `cargo install --path crates/morrow-cli`, or set \
                     `lsp.morrow.binary.path` in your Zed settings."
                )
            })?;
        let args = binary
            .as_ref()
            .and_then(|b| b.arguments.clone())
            .unwrap_or_else(|| DEFAULT_ARGS.iter().map(|arg| (*arg).to_string()).collect());
        let mut env = worktree.shell_env();
        if let Some(extra) = binary.and_then(|b| b.env) {
            env.extend(extra);
        }
        Ok(zed::Command { command, args, env })
    }

    fn language_server_initialization_options(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<serde_json::Value>> {
        Ok(Self::settings(language_server_id, worktree).initialization_options)
    }

    fn language_server_workspace_configuration(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<serde_json::Value>> {
        Ok(Self::settings(language_server_id, worktree).settings)
    }
}

zed::register_extension!(MorrowExtension);
