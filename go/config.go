//go:build morrow_config

package morrow

// Strict configuration needs a library built with
// `cargo build -p morrow-ffi --features config`; build Go code with
// `-tags morrow_config` to include this file.

/*
#include <stdlib.h>
#include "morrow.h"
*/
import "C"

import (
	"encoding/json"
	"fmt"
	"unsafe"
)

// ConfigFormat selects how Evaluate writes the result text.
type ConfigFormat uint32

const (
	ConfigJSON       ConfigFormat = C.MORROW_CONFIG_JSON
	ConfigJSONPretty ConfigFormat = C.MORROW_CONFIG_JSON_PRETTY
	ConfigYAML       ConfigFormat = C.MORROW_CONFIG_YAML
	ConfigTOML       ConfigFormat = C.MORROW_CONFIG_TOML
	ConfigKDL        ConfigFormat = C.MORROW_CONFIG_KDL
)

// ConfigLayer is one named sparse JSON document of export arguments.
type ConfigLayer struct {
	Name string
	JSON string
}

// ConfigOptions control composition. The zero value lets later layers win.
type ConfigOptions struct {
	// DenyConflicts rejects distinct explicit writes to one input leaf.
	DenyConflicts bool
	// Limits bound the export's run; nil uses the library defaults.
	Limits *Limits
	// Format of ConfigResult.Text; the zero value is compact JSON.
	Format ConfigFormat
	// ValueOnly skips text rendering. Text is nil on success.
	ValueOnly bool
}

func (opts ConfigOptions) textSlot(out **C.morrow_buffer) **C.morrow_buffer {
	if opts.ValueOnly {
		return nil
	}
	return out
}

func configText(buf *C.morrow_buffer) []byte {
	if buf == nil {
		return nil
	}
	return takeBuffer(buf)
}

// ConfigError is a rejected composition or a failed evaluation. Kind is a
// stable category such as "unknown_field", "conflict", "out_of_range",
// "missing_value" or "domain" (the export returned Err).
type ConfigError struct {
	Kind          string  `json:"kind"`
	Message       string  `json:"message"`
	Path          *string `json:"path"`
	Layer         *string `json:"layer"`
	PreviousLayer *string `json:"previous_layer"`
	status        error
}

func (e *ConfigError) Error() string { return "morrow: config " + e.Kind + ": " + e.Message }
func (e *ConfigError) Unwrap() error { return e.status }

// DefaultConfigSessionBytes is the default retained value-weight ceiling (16 MiB)
// for a ConfigSession, matching Rust ConfigSession::new.
const DefaultConfigSessionBytes = int(C.MORROW_CONFIG_SESSION_DEFAULT_BYTES)

// ConfigResult is an evaluated configuration.
type ConfigResult struct {
	// Value is the owned result; close it when done.
	Value *Value
	// Text is the result written in the requested format.
	Text  []byte
	Stats Stats
	// CacheHit reports whether a ConfigSession reused a cached outcome.
	CacheHit bool
}

// ConfigCacheStats reports cumulative cache counters and current occupancy for
// a ConfigSession.
type ConfigCacheStats struct {
	Hits          uint64
	Misses        uint64
	Evictions     uint64
	Refused       uint64
	Oversized     uint64
	CachedResults uint64
	RetainedBytes uint64
}

// Config is a configuration compiled once with its source defaults.
type Config struct{ p *C.morrow_config }

// CompileConfig compiles sources from root for strict configuration. On a
// compile error it returns the diagnostics, which the caller must close.
func (s *Sources) CompileConfig(root string) (*Config, *Diagnostics, error) {
	var config *C.morrow_config
	var diags *C.morrow_diagnostics
	status := C.morrow_config_compile(s.p, cstr(root), &config, &diags)
	if err := statusErr("compile config", status); err != nil {
		if diags != nil {
			return nil, &Diagnostics{p: diags}, err
		}
		return nil, nil, err
	}
	return &Config{p: config}, nil, nil
}

// Close frees the configuration. Programs from Program stay valid.
func (c *Config) Close() {
	if c != nil && c.p != nil {
		C.morrow_config_free(c.p)
		c.p = nil
	}
}

func (c *Config) handle() *C.morrow_config {
	if c == nil {
		return nil
	}
	return c.p
}

// Program shares the compiled image as an independently owned Program.
func (c *Config) Program() (*Program, error) {
	var program *C.morrow_program
	if err := statusErr("config program", C.morrow_config_program(c.handle(), &program)); err != nil {
		return nil, err
	}
	return &Program{p: program}, nil
}

// InputSchemaJSON is the JSON Schema (draft 2020-12) of one complete input
// document for export, with source defaults and integer bounds.
func (c *Config) InputSchemaJSON(export string) ([]byte, error) {
	var buf *C.morrow_buffer
	status := C.morrow_config_input_schema_json(c.handle(), cstr(export), &buf)
	if status != C.MORROW_OK {
		return nil, configErr("input schema "+export, status, nil)
	}
	return takeBuffer(buf), nil
}

// OutputSchemaJSON describes a successful strict result.
func (c *Config) OutputSchemaJSON(export string) ([]byte, error) {
	var buf *C.morrow_buffer
	status := C.morrow_config_output_schema_json(c.handle(), cstr(export), &buf)
	if status != C.MORROW_OK {
		return nil, configErr("output schema "+export, status, nil)
	}
	return takeBuffer(buf), nil
}

// ExplainJSON reports every write to the input leaf path (e.g. "web.port")
// across layers as versioned JSON.
func (c *Config) ExplainJSON(export string, layers []ConfigLayer, path string, denyConflicts bool) ([]byte, error) {
	if err := checkConfigLayers(layers); err != nil {
		return nil, err
	}
	arr, n, free := clayers(layers)
	defer free()
	var out, report *C.morrow_buffer
	status := C.morrow_config_explain_json(c.handle(), cstr(export), arr, n, cflags(denyConflicts),
		cstr(path), &out, &report)
	if status != C.MORROW_OK {
		return nil, configErr("explain "+export, status, report)
	}
	return takeBuffer(out), nil
}

// LayerEffectJSON compares plans with and without one layer under equal limits.
func (c *Config) LayerEffectJSON(export string, layers []ConfigLayer, layer string, opts ConfigOptions) ([]byte, error) {
	if err := checkConfigLayers(layers); err != nil {
		return nil, err
	}
	arr, n, free := clayers(layers)
	defer free()
	var out, report *C.morrow_buffer
	status := C.morrow_config_layer_effect_json(c.handle(), cstr(export), arr, n, cflags(opts.DenyConflicts),
		cstr(layer), climits(opts.Limits), &out, &report)
	if status != C.MORROW_OK {
		return nil, configErr("explain "+export, status, report)
	}
	return takeBuffer(out), nil
}

// Evaluate composes layers and runs the pure export. A trap is returned as
// a *Trap and rejected input or an Err result as a *ConfigError.
func (c *Config) Evaluate(export string, layers []ConfigLayer, opts ConfigOptions) (*ConfigResult, error) {
	if err := checkConfigLayers(layers); err != nil {
		return nil, err
	}
	arr, n, free := clayers(layers)
	defer free()
	var text, report *C.morrow_buffer
	var value *C.morrow_value
	var stats C.morrow_stats
	var trap *C.morrow_trap
	status := C.morrow_config_evaluate(c.handle(), cstr(export), arr, n, cflags(opts.DenyConflicts),
		climits(opts.Limits), C.uint32_t(opts.Format), opts.textSlot(&text), &value, &stats, &trap, &report)
	if status == C.MORROW_ERR_TRAP && trap != nil {
		if report != nil {
			C.morrow_buffer_free(report)
		}
		return nil, takeTrap(trap)
	}
	if status != C.MORROW_OK {
		return nil, configErr("evaluate "+export, status, report)
	}
	return &ConfigResult{Value: &Value{p: value}, Text: configText(text), Stats: statsOf(stats)}, nil
}

// ConfigSession reuses one immutable program's execution plan and VM with an
// optional bounded LRU result cache keyed by export, exact typed arguments, and
// all three limits. Only successful pure results are cached; traps, domain
// errors, impure exports, and entries exceeding the byte budget are never
// retained. Handles are not safe for concurrent use; use one session per
// goroutine.
type ConfigSession struct{ p *C.morrow_config_session }

// NewSession creates a ConfigSession tied to c with the default 16 MiB byte
// budget. Capacity 0 disables caching while still reusing the VM and plan.
// The session stays valid after c is closed.
func (c *Config) NewSession(capacity int) (*ConfigSession, error) {
	return c.NewSessionWithBudget(capacity, DefaultConfigSessionBytes)
}

// NewSessionWithBudget creates a ConfigSession tied to c with explicit entry
// count and retained value-weight ceilings.
func (c *Config) NewSessionWithBudget(capacity, maxBytes int) (*ConfigSession, error) {
	if capacity < 0 || maxBytes < 0 {
		return nil, fmt.Errorf("new config session: %w", ErrInvalidArg)
	}
	var cp *C.morrow_config
	if c != nil {
		cp = c.p
	}
	var session *C.morrow_config_session
	status := C.morrow_config_session_new(cp, C.size_t(capacity), C.size_t(maxBytes), &session)
	if status != C.MORROW_OK {
		return nil, configErr("new config session", status, nil)
	}
	return &ConfigSession{p: session}, nil
}

// NewConfigSession creates a ConfigSession tied to an ordinary compiled Program
// for typed Call invocations, with the default 16 MiB byte budget. The session
// stays valid after p is closed.
func (p *Program) NewConfigSession(capacity int) (*ConfigSession, error) {
	return p.NewConfigSessionWithBudget(capacity, DefaultConfigSessionBytes)
}

// NewConfigSessionWithBudget creates a ConfigSession tied to an ordinary
// compiled Program with explicit entry count and retained value-weight ceilings.
func (p *Program) NewConfigSessionWithBudget(capacity, maxBytes int) (*ConfigSession, error) {
	if capacity < 0 || maxBytes < 0 {
		return nil, fmt.Errorf("new config session: %w", ErrInvalidArg)
	}
	var pp *C.morrow_program
	if p != nil {
		pp = p.p
	}
	var session *C.morrow_config_session
	status := C.morrow_config_session_from_program(pp, C.size_t(capacity), C.size_t(maxBytes), &session)
	if status != C.MORROW_OK {
		return nil, configErr("new config session", status, nil)
	}
	return &ConfigSession{p: session}, nil
}

// Close frees the session. Closing a nil or already closed session is a no-op.
func (s *ConfigSession) Close() {
	if s != nil && s.p != nil {
		C.morrow_config_session_free(s.p)
		s.p = nil
	}
}

// Stats returns cumulative cache counters and current occupancy.
func (s *ConfigSession) Stats() (ConfigCacheStats, error) {
	var sp *C.morrow_config_session
	if s != nil {
		sp = s.p
	}
	var raw C.morrow_config_cache_stats
	status := C.morrow_config_session_stats(sp, &raw)
	if status != C.MORROW_OK {
		return ConfigCacheStats{}, configErr("config session stats", status, nil)
	}
	return ConfigCacheStats{
		Hits:          uint64(raw.hits),
		Misses:        uint64(raw.misses),
		Evictions:     uint64(raw.evictions),
		Refused:       uint64(raw.refused),
		Oversized:     uint64(raw.oversized),
		CachedResults: uint64(raw.cached_results),
		RetainedBytes: uint64(raw.retained_bytes),
	}, nil
}

// Clear drops all cached entries and resets RetainedBytes to zero while
// preserving cumulative counters.
func (s *ConfigSession) Clear() {
	if s != nil && s.p != nil {
		C.morrow_config_session_clear(s.p)
	}
}

// Evaluate composes layers and runs the pure export through s's bounded cache.
// Requires a session created from Config. On cache hits, Stats still holds the
// original deterministic run counters and CacheHit is true.
func (s *ConfigSession) Evaluate(export string, layers []ConfigLayer, opts ConfigOptions) (*ConfigResult, error) {
	if err := checkConfigLayers(layers); err != nil {
		return nil, err
	}
	var sp *C.morrow_config_session
	if s != nil {
		sp = s.p
	}
	arr, n, free := clayers(layers)
	defer free()
	var text, report *C.morrow_buffer
	var value *C.morrow_value
	var stats C.morrow_stats
	var hit C.bool
	var trap *C.morrow_trap
	status := C.morrow_config_session_evaluate(sp, cstr(export), arr, n, cflags(opts.DenyConflicts),
		climits(opts.Limits), C.uint32_t(opts.Format), opts.textSlot(&text), &value, &stats, &hit, &trap, &report)
	if status == C.MORROW_ERR_TRAP && trap != nil {
		if report != nil {
			C.morrow_buffer_free(report)
		}
		return nil, takeTrap(trap)
	}
	if status != C.MORROW_OK {
		return nil, configErr("evaluate "+export, status, report)
	}
	return &ConfigResult{
		Value:    &Value{p: value},
		Text:     configText(text),
		Stats:    statsOf(stats),
		CacheHit: bool(hit),
	}, nil
}

// Call runs the pure export on s with borrowed typed arguments. Works for
// sessions created from either Config or Program.
func (s *ConfigSession) Call(export string, args []ValueRef, opts ConfigOptions) (*ConfigResult, error) {
	var sp *C.morrow_config_session
	if s != nil {
		sp = s.p
	}
	if opts.DenyConflicts {
		return nil, fmt.Errorf("DenyConflicts requires layers: %w", ErrInvalidArg)
	}
	argPtrs, argc := argv(args)
	var text, report *C.morrow_buffer
	var value *C.morrow_value
	var stats C.morrow_stats
	var hit C.bool
	var trap *C.morrow_trap
	status := C.morrow_config_session_call(sp, cstr(export), argPtrs, argc,
		climits(opts.Limits), C.uint32_t(opts.Format), opts.textSlot(&text), &value, &stats, &hit, &trap, &report)
	if status == C.MORROW_ERR_TRAP && trap != nil {
		if report != nil {
			C.morrow_buffer_free(report)
		}
		return nil, takeTrap(trap)
	}
	if status != C.MORROW_OK {
		return nil, configErr("call "+export, status, report)
	}
	return &ConfigResult{
		Value:    &Value{p: value},
		Text:     configText(text),
		Stats:    statsOf(stats),
		CacheHit: bool(hit),
	}, nil
}

func cflags(denyConflicts bool) C.uint32_t {
	if denyConflicts {
		return C.MORROW_CONFIG_DENY_CONFLICTS
	}
	return 0
}

// Enforce the ABI limits before duplicating strings into C memory.
func checkConfigLayers(layers []ConfigLayer) error {
	budget := 4 << 20
	if len(layers) <= 64 {
		for _, layer := range layers {
			if len(layer.Name) > budget || len(layer.JSON) > budget-len(layer.Name) {
				return &ConfigError{Kind: "limit", Message: "configuration exceeds 4 MiB", status: ErrConfig}
			}
			budget -= len(layer.Name) + len(layer.JSON)
		}
		return nil
	}
	return &ConfigError{Kind: "limit", Message: "configuration exceeds 64 layers", status: ErrConfig}
}

// clayers copies layers into C memory: cgo forbids passing Go memory that
// holds Go pointers.
func clayers(layers []ConfigLayer) (*C.morrow_config_layer, C.size_t, func()) {
	if len(layers) == 0 {
		return nil, 0, func() {}
	}
	size := C.size_t(len(layers)) * C.size_t(unsafe.Sizeof(C.morrow_config_layer{}))
	arr := (*C.morrow_config_layer)(C.malloc(size))
	items := unsafe.Slice(arr, len(layers))
	owned := make([]unsafe.Pointer, 0, 2*len(layers))
	view := func(s string) C.morrow_str {
		if len(s) == 0 {
			return C.morrow_str{}
		}
		p := C.CBytes([]byte(s))
		owned = append(owned, p)
		return C.morrow_str{ptr: (*C.char)(p), len: C.size_t(len(s))}
	}
	for i, l := range layers {
		items[i] = C.morrow_config_layer{name: view(l.Name), json: view(l.JSON)}
	}
	return arr, C.size_t(len(layers)), func() {
		for _, p := range owned {
			C.free(p)
		}
		C.free(unsafe.Pointer(arr))
	}
}

func configErr(op string, status C.morrow_status, report *C.morrow_buffer) error {
	base := statusErr(op, status)
	if report == nil {
		if detail := gostr(C.morrow_last_error()); detail != "" {
			return fmt.Errorf("%w: %s", base, detail)
		}
		return base
	}
	ce := &ConfigError{status: base}
	if err := json.Unmarshal(takeBuffer(report), ce); err != nil {
		return base
	}
	return ce
}
