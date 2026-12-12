// export is the export this host calls.
const export = "complete"

// capabilityCeiling lists the host functions a plugin may reach. A candidate whose
// `complete` can reach anything else is rejected before it loads.
var capabilityCeiling = []string{"host.git_branches", "host.env"}

// host is the host side of interfaces/host.mr. This demo answers with fixed data; a real
// host would ask Git and the process environment here.
type host struct{}

func (host) GitBranches(cwd string) ([]string, error) {
	return []string{"main", "feature/login", "fix-typo"}, nil
}

// Env exposes no environment: the plugin falls back to `main` as the default branch.
func (host) Env(name string) (*string, error) {
	return nil, nil
}

// dispatch completes `git switch ` in /repo through the typed bindings.
func dispatch(vm *morrow.VM, instance *morrow.Instance) (string, error) {
	ctx := bindings.Context{Words: []string{"git", "switch"}, Current: "", Cwd: "/repo"}
	rows, _, err := bindings.Complete(vm, instance, &limits, ctx)
	if err != nil {
		return "", err
	}
	values := make([]string, 0, len(rows))
	for _, row := range rows {
		values = append(values, row.Value)
	}
	return fmt.Sprintf("%d rows: %s", len(rows), strings.Join(values, ", ")), nil
}
