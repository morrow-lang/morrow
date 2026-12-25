//go:build (linux || darwin) && (amd64 || arm64)

package morrow

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

const corpus = "../../conformance"

var testhost = map[string]HostFunc{
	"testhost.echo_int":  func(_ context.Context, a []Value) (Value, uint64, error) { return a[0], 0, nil },
	"testhost.echo_str":  func(_ context.Context, a []Value) (Value, uint64, error) { return a[0], 0, nil },
	"testhost.fail_with": func(_ context.Context, a []Value) (Value, uint64, error) { return nil, 0, errors.New(a[0].(string)) },
	"testhost.bad_type":  func(context.Context, []Value) (Value, uint64, error) { return "not an Int", 0, nil },
	"testhost.charge_fuel": func(_ context.Context, a []Value) (Value, uint64, error) {
		return a[0], uint64(a[0].(int64)), nil
	},
}

// literal parses the argument forms used by `//! call:` lines.
type literal struct{ s string }

func (p *literal) eat(c string) bool {
	p.s = strings.TrimLeft(p.s, " ")
	rest, ok := strings.CutPrefix(p.s, c)
	p.s = rest
	return ok
}
func (p *literal) list(end string) []Value {
	vs := []Value{}
	for !p.eat(end) {
		vs = append(vs, p.value())
		p.eat(",")
	}
	return vs
}
func (p *literal) value() Value {
	switch {
	case p.eat("["):
		return p.list("]")
	case p.eat("()"):
		return nil
	case strings.HasPrefix(p.s, `"`):
		q, err := strconv.QuotedPrefix(p.s)
		if err != nil {
			panic(p.s)
		}
		p.s = p.s[len(q):]
		v, _ := strconv.Unquote(q)
		return v
	}
	n := strings.IndexAny(p.s, ",]() ")
	if n < 0 {
		n = len(p.s)
	}
	word := p.s[:n]
	p.s = p.s[n:]
	if p.eat("(") {
		return Record{word, p.list(")")}
	}
	if b, err := strconv.ParseBool(word); err == nil && len(word) > 1 {
		return b
	}
	if i, err := strconv.ParseInt(word, 10, 64); err == nil {
		return i
	}
	f, err := strconv.ParseFloat(word, 64)
	if err != nil {
		panic(word)
	}
	return f
}

func runCase(path string, slice uint64) (skip bool, err error) {
	text, err := os.ReadFile(path)
	if err != nil {
		return false, err
	}
	want := map[string]string{}
	modules := map[string]string{"main": string(text)}
	limits := map[string]uint64{"fuel": 100_000, "memory": 1 << 20, "depth": 64}
	for _, line := range strings.Split(string(text), "\n") {
		line, ok := strings.CutPrefix(line, "//! ")
		if !ok {
			continue
		}
		key, value, _ := strings.Cut(line, ":")
		value = strings.TrimSpace(value)
		switch key {
		case "lib":
			name, file, _ := strings.Cut(value, "=")
			b, err := os.ReadFile(filepath.Join(filepath.Dir(path), file))
			if err != nil {
				return false, err
			}
			modules[name] = string(b)
		case "limits":
			for _, f := range strings.Fields(value) {
				k, v, _ := strings.Cut(f, "=")
				if limits[k], err = strconv.ParseUint(v, 10, 64); err != nil {
					return false, err
				}
			}
		default:
			want[key] = value
		}
	}
	expect := want["expect"]
	if expect == "" {
		return true, nil // a library module
	}
	program, err := Compile("main", modules)
	if codes, ok := strings.CutPrefix(expect, "diagnostics "); ok {
		var bad *CompileError
		if !errors.As(err, &bad) {
			return false, fmt.Errorf("want %s, got %v", codes, err)
		}
		got := map[string]bool{}
		for _, d := range bad.Diagnostics {
			got[d.Code] = true
		}
		for _, code := range strings.Split(codes, ",") {
			if !got[strings.TrimSpace(code)] {
				return false, fmt.Errorf("want %s, got %v", codes, got)
			}
		}
		return false, nil
	}
	if err != nil {
		return false, err
	}
	defer program.Close()
	if expect == "ok" {
		return false, nil
	}
	name, args, _ := strings.Cut(want["call"], "(")
	p := literal{args}
	result, err := program.call(context.Background(), name, p.list(")"), testhost,
		Limits{Fuel: limits["fuel"], MemoryBytes: limits["memory"], CallDepth: uint32(limits["depth"])}, slice)
	var got string
	var stats Stats
	var trap *Trap
	if errors.As(err, &trap) {
		got, stats = "trap "+trap.Kind, trap.Stats
	} else if err != nil {
		return false, err
	} else {
		got, stats = "value "+result.Text, result.Stats
	}
	if got != expect {
		return false, fmt.Errorf("want %s, got %s", expect, got)
	}
	for key, n := range map[string]uint64{"fuel": stats.FuelUsed, "mem_peak": stats.MemPeak} {
		if w := want[key]; w != "" && w != "*" && w != strconv.FormatUint(n, 10) {
			return false, fmt.Errorf("%s: want %s, got %d", key, w, n)
		}
	}
	return false, nil
}

func TestConformance(t *testing.T) {
	for _, slice := range []uint64{100_000, 7} {
		cases := 0
		for dir, want := range map[string]int{"check": 63, "run": 98, "limits": 13, "host": 13} {
			files, err := filepath.Glob(filepath.Join(corpus, dir, "*.mr"))
			if err != nil {
				t.Fatal(err)
			}
			ran := 0
			for _, file := range files {
				skip, err := runCase(file, slice)
				if err != nil {
					t.Errorf("slice %d: %s/%s: %v", slice, dir, filepath.Base(file), err)
				}
				if !skip {
					ran++
				}
			}
			if ran < want {
				t.Errorf("%s: ran %d cases, want at least %d", dir, ran, want)
			}
			cases += ran
		}
		t.Logf("slice %d: %d cases", slice, cases)
	}
}
