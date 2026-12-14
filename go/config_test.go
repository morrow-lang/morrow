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
