// {{name}}: a Go application that embeds Morrow plugins.
//
// The host loads plugins/sample.mr through a transactional live reloader, calls it through
// the typed bindings in bindings/bindings.go, and records every call as a replayable
// transcript in traces/latest.json.
//
//	go run .           load the plugin, call it once, record the call
//	go run . --watch   keep running and reload the plugin whenever the file changes
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"time"

	morrow "github.com/morrow-lang/morrow/go"

	"{{package}}/bindings"
)

const (
	// pluginPath is the plugin this host loads and watches.
	pluginPath = "plugins/sample.mr"
	// pluginModule is the plugin's module name: its file stem, as `morrow replay` names it,
	// so the transcripts this host records replay with the CLI.
	pluginModule = "sample"
	// interfacePath is the typed host interface the bindings were generated from.
	interfacePath = "interfaces/host.mr"
	// latestTrace is where every call is recorded.
	latestTrace = "traces/latest.json"
)

// limits is the budget of every call: the same values as [limits] in morrow.toml.
var limits = morrow.Limits{Fuel: 100_000, MemoryBytes: 1_048_576, CallDepth: 64}

// @@HOST@@

// active is the plugin generation that currently serves calls.
type active struct {
	generation int
	program    *morrow.Program
	instance   *morrow.Instance
}

func (a *active) close() {
	a.instance.Close()
	a.program.Close()
}

// reloader implements transactional live reloading: a candidate replaces the active plugin
// only after it compiles, matches the interface contract, stays inside the capability
// ceiling, and passes its own tests. If any step fails, the previous generation keeps
// serving.
type reloader struct {
	path        string
	fingerprint string
	active      *active
}

// reload returns whether a new generation was swapped in, or why the candidate was rejected.
func (r *reloader) reload() (bool, error) {
	source, err := os.ReadFile(r.path)
	if err != nil {
		return false, fmt.Errorf("cannot read the plugin: %w", err)
	}
	sum := sha256.Sum256(source)
	fingerprint := hex.EncodeToString(sum[:])
	if fingerprint == r.fingerprint {
		return false, nil
	}
	r.fingerprint = fingerprint
	program, instance, err := checkCandidate(r.path, string(source))
	if err != nil {
		return false, err
	}
	next := &active{generation: 1, program: program, instance: instance}
	if r.active != nil {
		next.generation = r.active.generation + 1
		r.active.close()
	}
	r.active = next
	return true, nil
}

// checkCandidate runs every check a candidate must pass before it may serve calls.
func checkCandidate(path, source string) (*morrow.Program, *morrow.Instance, error) {
	iface, err := os.ReadFile(interfacePath)
	if err != nil {
		return nil, nil, err
	}
	// The plugin first, then the interface: the order `morrow check` loads them in. The
	// program digest in every transcript depends on it.
	sources := morrow.NewSources()
	defer sources.Close()
	if err := sources.Add(pluginModule, source); err != nil {
		return nil, nil, err
	}
	if err := sources.Add("host", string(iface)); err != nil {
		return nil, nil, err
	}
	// 1. Compile the production program.
	program, diags, err := sources.Compile(pluginModule)
	if err != nil {
		if diags != nil {
			defer diags.Close()
			return nil, nil, fmt.Errorf("does not compile: %s", diags.JSON())
		}
		return nil, nil, fmt.Errorf("does not compile: %w", err)
	}
	ok := false
	defer func() {
		if !ok {
			program.Close()
		}
	}()
	// 2. Its exports and externs must match the interface the bindings were generated from.
	if err := bindings.Verify(program); err != nil {
		return nil, nil, fmt.Errorf("does not match %s: %w", interfacePath, err)
	}
	// 3. The export may only reach host functions inside this host's ceiling. The analysis
	//    reads the bytecode and runs nothing.
	reached, err := program.Reaches(export)
	if err != nil {
		return nil, nil, fmt.Errorf("missing export %q: %w", export, err)
	}
	var denied []string
	for _, name := range reached {
		if !slices.Contains(capabilityCeiling, name) {
			denied = append(denied, name)
		}
	}
	if len(denied) > 0 {
		return nil, nil, fmt.Errorf("%q may call host functions outside this host's ceiling: %s", export, strings.Join(denied, ", "))
	}
	// 4. The plugin's own `test` blocks must pass, with their mocks, inside the sandbox.
	if err := runGuestTests(path); err != nil {
		return nil, nil, err
	}
	// 5. Link every extern to the host.
	instance, err := bindings.Instantiate(program, host{})
	if err != nil {
		return nil, nil, fmt.Errorf("cannot link: %w", err)
	}
	ok = true
	return program, instance, nil
}

// runGuestTests runs the plugin's tests with `morrow test`, which the Go package does not
// expose. Set MORROW_CLI to use a morrow binary that is not on PATH.
func runGuestTests(path string) error {
	cli := os.Getenv("MORROW_CLI")
	if cli == "" {
		cli = "morrow"
	}
	out, err := exec.Command(cli, "test", "--json", "--lib", "host="+interfacePath, path).Output()
	var report struct {
		Tests []struct {
			Name   string `json:"name"`
			Passed bool   `json:"passed"`
		} `json:"tests"`
	}
	if jsonErr := json.Unmarshal(out, &report); jsonErr != nil {
		return fmt.Errorf("cannot run the plugin's tests with %s: %w", cli, errors.Join(err, jsonErr))
	}
	var failed []string
	for _, test := range report.Tests {
		if !test.Passed {
			failed = append(failed, test.Name)
		}
	}
	if len(failed) > 0 || err != nil {
		return fmt.Errorf("failing tests: %s", strings.Join(failed, ", "))
	}
	return nil
}

// serve calls the active plugin with the sample request and records the call.
func serve(a *active) error {
	vm := morrow.NewVM()
	defer vm.Close()
	if err := vm.SetRecording(true); err != nil {
		return err
	}
	answer, err := dispatch(vm, a.instance)
	if err != nil {
		return err
	}
	fmt.Printf("generation %d: %s\n", a.generation, answer)
	transcript, err := vm.TakeTranscriptJSON()
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(latestTrace), 0o755); err != nil {
		return err
	}
	if err := os.WriteFile(latestTrace, append(transcript, '\n'), 0o644); err != nil {
		return err
	}
	fmt.Printf("recorded %s; replay it with `morrow replay %s %s`\n", latestTrace, pluginPath, latestTrace)
	return nil
}

func main() {
	watch := slices.Contains(os.Args[1:], "--watch")
	r := &reloader{path: pluginPath}
	for {
		swapped, err := r.reload()
		switch {
		case err != nil && r.active != nil:
			fmt.Fprintf(os.Stderr, "rejected %s: %v\nkeeping generation %d\n", pluginPath, err, r.active.generation)
		case err != nil:
			fmt.Fprintf(os.Stderr, "rejected %s: %v\n", pluginPath, err)
		case swapped:
			fmt.Printf("loaded %s as generation %d\n", pluginPath, r.active.generation)
			if err := serve(r.active); err != nil {
				fmt.Fprintf(os.Stderr, "call failed: %v\n", err)
			}
		}
		if !watch {
			break
		}
		time.Sleep(500 * time.Millisecond)
	}
	if r.active == nil {
		os.Exit(1)
	}
	r.active.close()
}
