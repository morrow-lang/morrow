//go:build morrow_config

package morrow

import (
	"encoding/json"
	"errors"
	"strings"
	"testing"
)

const configSource = `type Port = Int where 0 < self && self < 65536
pub record Web {
    port: Port = 8080,
    host: String = "localhost",
}
pub pure fn main(web: Web) -> Web { web }
pub pure fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}
pub extern fn host_read() -> Int
pub fn impure() -> Int { host_read() }
`

func compileConfig(t *testing.T) *Config {
	t.Helper()
	sources := NewSources()
	defer sources.Close()
	if err := sources.Add("app", configSource); err != nil {
		t.Fatal(err)
	}
	config, diags, err := sources.CompileConfig("app")
	if err != nil {
		if diags != nil {
			defer diags.Close()
			t.Fatalf("compile: %v: %s", err, diags.JSON())
		}
		t.Fatal(err)
	}
	return config
}

func TestConfigEvaluateMergesLayers(t *testing.T) {
	config := compileConfig(t)
	defer config.Close()
	layers := []ConfigLayer{
		{Name: "base", JSON: `{"web":{"port":443}}`},
		{Name: "local", JSON: `{"web":{"host":"example.org"}}`},
	}
	result, err := config.Evaluate("main", layers, ConfigOptions{})
	if err != nil {
		t.Fatal(err)
	}
	defer result.Value.Close()
	var got map[string]any
	if err := json.Unmarshal(result.Text, &got); err != nil {
		t.Fatal(err)
	}
	if got["port"] != float64(443) || got["host"] != "example.org" {
		t.Fatalf("got %v", got)
	}
	if result.Value.Ref().Kind() != KindRecord || result.Stats.FuelUsed == 0 {
		t.Fatalf("unexpected value or stats")
	}

	yaml, err := config.Evaluate("main", []ConfigLayer{{Name: "d", JSON: `{"web":{}}`}},
		ConfigOptions{Format: ConfigYAML})
	if err != nil {
		t.Fatal(err)
	}
	yaml.Value.Close()
	if !strings.Contains(string(yaml.Text), "port: 8080") {
		t.Fatalf("yaml: %s", yaml.Text)
	}
}

func TestConfigErrors(t *testing.T) {
	config := compileConfig(t)
	defer config.Close()
	layers := []ConfigLayer{
		{Name: "base", JSON: `{"web":{"port":443}}`},
		{Name: "local", JSON: `{"web":{"port":444}}`},
	}
	_, err := config.Evaluate("main", layers, ConfigOptions{DenyConflicts: true})
	var ce *ConfigError
	if !errors.As(err, &ce) || ce.Kind != "conflict" || *ce.Path != "web.port" ||
		*ce.Layer != "local" || *ce.PreviousLayer != "base" {
		t.Fatalf("conflict: %v", err)
	}
	if !errors.Is(err, ErrConfig) {
		t.Fatalf("want ErrConfig: %v", err)
	}

	_, err = config.Evaluate("missing", nil, ConfigOptions{})
	if !errors.Is(err, ErrNotFound) {
		t.Fatalf("missing export: %v", err)
	}

	tight := Limits{Fuel: 50, MemoryBytes: DefaultLimits.MemoryBytes, CallDepth: 64}
	_, err = config.Evaluate("spin", []ConfigLayer{{Name: "x", JSON: `{"n":1000}`}},
		ConfigOptions{Limits: &tight})
	var trap *Trap
	if !errors.As(err, &trap) || trap.Kind != TrapOutOfFuel {
		t.Fatalf("trap: %v", err)
	}
}

func TestConfigExplainSchemaProgram(t *testing.T) {
	config := compileConfig(t)
	defer config.Close()
	layers := []ConfigLayer{{Name: "local", JSON: `{"web":{"port":444}}`}}
	effect, err := config.LayerEffectJSON("main", layers, "local", ConfigOptions{})
	if err != nil || !strings.Contains(string(effect), "morrow-config-layer-effect") {
		t.Fatalf("effect: %v %s", err, effect)
	}
	explained, err := config.ExplainJSON("main", layers, "web.port", false)
	if err != nil || !strings.Contains(string(explained), `"source":"local","value":444`) {
		t.Fatalf("explain: %v %s", err, explained)
	}
	out, err := config.OutputSchemaJSON("main")
	if err != nil || !strings.Contains(string(out), "draft/2020-12") {
		t.Fatalf("output schema: %v %s", err, out)
	}
	schema, err := config.InputSchemaJSON("main")
	if err != nil || !strings.Contains(string(schema), "8080") {
		t.Fatalf("schema: %v %s", err, schema)
	}
	program, err := config.Program()
	if err != nil {
		t.Fatal(err)
	}
	defer program.Close()
	if size := program.LogicalSize(); size == 0 {
		t.Fatalf("empty program")
	}
}

func TestLayerBounds(t *testing.T) {
	for _, layers := range [][]ConfigLayer{make([]ConfigLayer, 65), {{Name: "x", JSON: strings.Repeat(" ", 4<<20)}}} {
		err := checkConfigLayers(layers)
		var rejection *ConfigError
		if !errors.As(err, &rejection) || !errors.Is(err, ErrConfig) || rejection.Kind != "limit" {
			t.Fatalf("unexpected error %v", err)
		}
	}
}

func TestConfigSessionCachingLimitsPurityAndClear(t *testing.T) {
	config := compileConfig(t)
	session, err := config.NewSession(8)
	if err != nil {
		t.Fatal(err)
	}
	defer session.Close()
	// Session stays valid after closing the Config handle.
	config.Close()

	layers := []ConfigLayer{
		{Name: "base", JSON: `{"web":{"port":443}}`},
		{Name: "local", JSON: `{"web":{"host":"example.org"}}`},
	}
	baseLimits := DefaultLimits
	first, err := session.Evaluate("main", layers, ConfigOptions{Limits: &baseLimits})
	if err != nil {
		t.Fatal(err)
	}
	defer first.Value.Close()
	if first.CacheHit || first.Stats.FuelUsed == 0 {
		t.Fatalf("expected initial miss with nonzero fuel, got %+v", first)
	}

	second, err := session.Evaluate("main", layers, ConfigOptions{Limits: &baseLimits, Format: ConfigYAML})
	if err != nil {
		t.Fatal(err)
	}
	defer second.Value.Close()
	if !second.CacheHit || second.Stats != first.Stats || !strings.Contains(string(second.Text), "port: 443") {
		t.Fatalf("expected deterministic cache hit, got %+v text=%s", second, second.Text)
	}

	// Exact limit matching: every limit field is part of the cache key.
	varied := []Limits{
		{Fuel: baseLimits.Fuel + 1, MemoryBytes: baseLimits.MemoryBytes, CallDepth: baseLimits.CallDepth},
		{Fuel: baseLimits.Fuel, MemoryBytes: baseLimits.MemoryBytes / 2, CallDepth: baseLimits.CallDepth},
		{Fuel: baseLimits.Fuel, MemoryBytes: baseLimits.MemoryBytes, CallDepth: 32},
	}
	for _, lim := range varied {
		l := lim
		miss, err := session.Evaluate("main", layers, ConfigOptions{Limits: &l})
		if err != nil {
			t.Fatal(err)
		}
		miss.Value.Close()
		if miss.CacheHit || miss.Stats != first.Stats {
			t.Fatalf("expected miss for varied limit %+v, got %+v", l, miss)
		}
		hit, err := session.Evaluate("main", layers, ConfigOptions{Limits: &l})
		if err != nil {
			t.Fatal(err)
		}
		hit.Value.Close()
		if !hit.CacheHit || hit.Stats != first.Stats {
			t.Fatalf("expected hit for varied limit %+v, got %+v", l, hit)
		}
	}

	// Impure export is refused and counted.
	_, err = session.Evaluate("impure", nil, ConfigOptions{})
	var ce *ConfigError
	if !errors.As(err, &ce) || ce.Kind != "impure_export" {
		t.Fatalf("expected impure_export, got %v", err)
	}

	// Traps are never cached and cannot be bypassed by a looser cached entry.
	spinLayers := []ConfigLayer{{Name: "x", JSON: `{"n":500}`}}
	spinOK, err := session.Evaluate("spin", spinLayers, ConfigOptions{Limits: &baseLimits})
	if err != nil {
		t.Fatal(err)
	}
	spinOK.Value.Close()
	tight := Limits{Fuel: spinOK.Stats.FuelUsed / 2, MemoryBytes: baseLimits.MemoryBytes, CallDepth: 64}
	_, err = session.Evaluate("spin", spinLayers, ConfigOptions{Limits: &tight})
	var trap *Trap
	if !errors.As(err, &trap) || trap.Kind != TrapOutOfFuel {
		t.Fatalf("expected out_of_fuel trap, got %v", err)
	}

	stats, err := session.Stats()
	if err != nil {
		t.Fatal(err)
	}
	if stats.Hits != 4 || stats.Misses != 6 || stats.Refused != 1 || stats.CachedResults != 5 || stats.RetainedBytes == 0 {
		t.Fatalf("unexpected cache stats: %+v", stats)
	}

	session.Clear()
	cleared, err := session.Stats()
	if err != nil {
		t.Fatal(err)
	}
	if cleared.CachedResults != 0 || cleared.RetainedBytes != 0 || cleared.Hits != 4 {
		t.Fatalf("unexpected stats after clear: %+v", cleared)
	}
	after, err := session.Evaluate("main", layers, ConfigOptions{Limits: &baseLimits})
	if err != nil {
		t.Fatal(err)
	}
	after.Value.Close()
	if after.CacheHit || after.Stats != first.Stats {
		t.Fatalf("expected miss after clear with deterministic stats, got %+v", after)
	}
}

func TestConfigSessionBudgetEvictionAndProgramCall(t *testing.T) {
	sources := NewSources()
	defer sources.Close()
	if err := sources.Add("app", `
pub pure fn echo(x: String) -> String { x }
pub pure fn nested(x: Option<Option<String>>) -> Bool { x.is_some() }
`); err != nil {
		t.Fatal(err)
	}
	cfg, diags, err := sources.CompileConfig("app")
	if err != nil {
		if diags != nil {
			diags.Close()
		}
		t.Fatal(err)
	}
	defer cfg.Close()

	// Tight byte budget evicts and tracks oversized outcomes.
	budgeted, err := cfg.NewSessionWithBudget(64, 400)
	if err != nil {
		t.Fatal(err)
	}
	defer budgeted.Close()
	for _, tc := range []struct {
		text string
		hit  bool
	}{
		{"abc", false},
		{"def", false},
		{"a very large input", false},
		{"def", true},
	} {
		res, err := budgeted.Evaluate("echo", []ConfigLayer{{Name: "l", JSON: `{"x":"` + tc.text + `"}`}}, ConfigOptions{})
		if err != nil {
			t.Fatal(err)
		}
		res.Value.Close()
		if res.CacheHit != tc.hit {
			t.Fatalf("%q: want hit=%v got %v", tc.text, tc.hit, res.CacheHit)
		}
		st, err := budgeted.Stats()
		if err != nil {
			t.Fatal(err)
		}
		if st.RetainedBytes > 400 {
			t.Fatalf("retained %d > 400", st.RetainedBytes)
		}
	}
	st, err := budgeted.Stats()
	if err != nil {
		t.Fatal(err)
	}
	if st.Evictions != 1 || st.Oversized != 1 {
		t.Fatalf("unexpected budget stats: %+v", st)
	}

	// Capacity 0 disables caching.
	disabled, err := cfg.NewSession(0)
	if err != nil {
		t.Fatal(err)
	}
	defer disabled.Close()
	for range 2 {
		res, err := disabled.Evaluate("echo", []ConfigLayer{{Name: "l", JSON: `{"x":"a"}`}}, ConfigOptions{})
		if err != nil {
			t.Fatal(err)
		}
		res.Value.Close()
		if res.CacheHit {
			t.Fatalf("capacity 0 must not cache")
		}
	}

	// Program-backed session supports typed Call and distinguishes None vs Some(None).
	prog, err := cfg.Program()
	if err != nil {
		t.Fatal(err)
	}
	psess, err := prog.NewConfigSession(4)
	if err != nil {
		prog.Close()
		t.Fatal(err)
	}
	defer psess.Close()
	prog.Close()

	if _, err := psess.Evaluate("echo", nil, ConfigOptions{}); !errors.Is(err, ErrInvalidArg) {
		t.Fatalf("program-only Evaluate should fail with ErrInvalidArg, got %v", err)
	}

	noneVal, err := Variant("Option", "None")
	if err != nil {
		t.Fatal(err)
	}
	defer noneVal.Close()
	innerNone, err := Variant("Option", "None")
	if err != nil {
		t.Fatal(err)
	}
	someNone, err := Variant("Option", "Some", innerNone)
	if err != nil {
		t.Fatal(err)
	}
	defer someNone.Close()

	for _, tc := range []struct {
		arg  ValueRef
		want bool
	}{
		{noneVal.Ref(), false},
		{someNone.Ref(), true},
	} {
		miss, err := psess.Call("nested", []ValueRef{tc.arg}, ConfigOptions{})
		if err != nil {
			t.Fatal(err)
		}
		got, err := miss.Value.Ref().Bool()
		miss.Value.Close()
		if err != nil || got != tc.want || miss.CacheHit {
			t.Fatalf("miss: got=%v want=%v hit=%v err=%v", got, tc.want, miss.CacheHit, err)
		}
		hit, err := psess.Call("nested", []ValueRef{tc.arg}, ConfigOptions{})
		if err != nil {
			t.Fatal(err)
		}
		hit.Value.Close()
		if !hit.CacheHit || hit.Stats != miss.Stats {
			t.Fatalf("expected hit with identical stats: %+v vs %+v", hit, miss)
		}
	}

	if _, err := cfg.NewSession(-1); !errors.Is(err, ErrInvalidArg) {
		t.Fatalf("negative capacity: %v", err)
	}
}

func TestConfigTypedOnly(t *testing.T) {
	var missing *Config
	if _, err := missing.OutputSchemaJSON("main"); err == nil {
		t.Fatal("missing handle")
	}
	cfg := compileConfig(t)
	defer cfg.Close()
	sess, err := cfg.NewSession(0)
	if err != nil {
		t.Fatal(err)
	}
	defer sess.Close()
	if _, err := sess.Call("spin", nil, ConfigOptions{DenyConflicts: true}); !errors.Is(err, ErrInvalidArg) {
		t.Fatal(err)
	}
	r, err := sess.Evaluate("spin", []ConfigLayer{{"test", `{"n":1}`}}, ConfigOptions{Format: ConfigTOML, ValueOnly: true})
	if err != nil {
		t.Fatal(err)
	}
	defer r.Value.Close()
	if r.Text != nil {
		t.Fatal("unexpected text")
	}
}
