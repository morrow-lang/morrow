/** The export this host calls. */
const EXPORT = "complete";

/**
 * Host functions a plugin may reach. A candidate whose `complete` can reach anything else is
 * rejected before it loads.
 */
const CAPABILITY_CEILING: readonly string[] = ["host.git_branches", "host.env"];

/**
 * The host side of interfaces/host.mr. This demo answers with fixed data; a real host would
 * ask Git and the process environment here.
 */
class Host implements bindings.HostHost {
  gitBranches(_cwd: string): readonly string[] {
    return ["main", "feature/login", "fix-typo"];
  }

  /** Expose no environment: the plugin falls back to `main` as the default branch. */
  env(_name: string): string | undefined {
    return undefined;
  }
}

/** The request this demo sends, encoded by the typed bindings: complete `git switch ` in /repo. */
function sampleArgs(): MorrowValue[] {
  return [bindings.encodeContext({ words: ["git", "switch"], current: "", cwd: "/repo" })];
}

/** Decode the plugin's answer with the typed bindings. */
function describe(done: Done): string {
  const rows = bindings.decodeCompleteReturn(done);
  return `${rows.length} rows: ${rows.map((row) => row.value).join(", ")}`;
}
