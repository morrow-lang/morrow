/// The export this host calls.
const EXPORT: &str = "complete";

/// Host functions a plugin may reach. A candidate whose `complete` can reach anything else is
/// rejected before it loads.
const CAPABILITY_CEILING: &[bindings::Capability] = &[
    bindings::Capability::GitBranches,
    bindings::Capability::Env,
];

/// The host side of `interfaces/host.mr`. This demo answers with fixed data; a real host would
/// ask Git and the process environment here.
struct Host;

impl bindings::Externs for Host {
    fn git_branches(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        _cwd: String,
    ) -> Result<Vec<String>, morrow::HostError> {
        Ok(vec![
            "main".to_owned(),
            "feature/login".to_owned(),
            "fix-typo".to_owned(),
        ])
    }

    fn env(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        _name: String,
    ) -> Result<Option<String>, morrow::HostError> {
        // Expose no environment: the plugin falls back to `main` as the default branch.
        Ok(None)
    }
}

/// The request this demo sends: complete `git switch ` in `/repo`.
fn sample_request() -> Result<Vec<HostValue>, morrow::ValueConversionError> {
    let ctx = bindings::Context {
        words: vec!["git".to_owned(), "switch".to_owned()],
        current: String::new(),
        cwd: "/repo".to_owned(),
    };
    Ok(vec![morrow::IntoValue::into_value(ctx)?])
}

/// Decode the plugin's answer with the typed bindings.
fn describe(value: &HostValue) -> Result<String, morrow::ValueConversionError> {
    let rows = bindings::decode_complete_return(value)?;
    let values: Vec<&str> = rows.iter().map(|row| row.value.as_str()).collect();
    Ok(format!("{} rows: {}", rows.len(), values.join(", ")))
}
