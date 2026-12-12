# The export this host calls.
EXPORT = "complete"

# Host functions a plugin may reach. A candidate whose `complete` can reach anything else is
# rejected before it loads.
CAPABILITY_CEILING = ["host.git_branches", "host.env"]


class Host:
    """The host side of interfaces/host.mr. This demo answers with fixed data; a real host
    would ask Git and the process environment here."""

    def git_branches(self, cwd: str) -> list[str]:
        return ["main", "feature/login", "fix-typo"]

    def env(self, name: str) -> str | None:
        # Expose no environment: the plugin falls back to `main` as the default branch.
        return None


def sample_args() -> list[Any]:
    """The request this demo sends, encoded by the typed bindings: complete `git switch `."""
    return [bindings.Context(words=["git", "switch"], current="", cwd="/repo").to_morrow()]


def describe(value: Any) -> str:
    """Decode the plugin's answer with the typed bindings."""
    rows = bindings.decode_complete_return(value)
    return f"{len(rows)} rows: {', '.join(row.value for row in rows)}"
