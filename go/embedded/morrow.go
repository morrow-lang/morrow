//go:build (linux || darwin) && (amd64 || arm64)

// Package morrow compiles and runs Morrow scripts from Go without cgo.
//
// It is experimental: the API may change in any release. See README.md for how it works and
// what is missing compared with github.com/morrow-lang/morrow/go.
package morrow

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"strings"
	"sync"
)

// Limits are per-call resource budgets.
type Limits struct {
	Fuel        uint64
	MemoryBytes uint64
	CallDepth   uint32
}

// DefaultLimits matches the other Morrow libraries.
var DefaultLimits = Limits{Fuel: 100_000, MemoryBytes: 1024 * 1024, CallDepth: 64}

// Stats are deterministic resource counters of one call.
type Stats struct{ FuelUsed, MemPeak uint64 }

// Trap is a run that Morrow stopped, for example because it ran out of fuel.
type Trap struct {
	Kind    string // for example "OutOfFuel"
	Message string
	JSON    string
	Stats   Stats
}

func (t *Trap) Error() string { return "morrow: trap: " + t.Message }

// Diagnostic is one problem the compiler found.
type Diagnostic struct {
	Code     string `json:"code"` // for example "E0308"
	Severity string `json:"severity"`
	Message  string `json:"message"`
	Module   string `json:"module"`
	Line     int    `json:"line"`
	Col      int    `json:"col"`
}

// CompileError lists the problems in a script. JSON adds labels, notes and suggested fixes.
type CompileError struct {
	Diagnostics []Diagnostic `json:"diagnostics"`
	JSON        string       `json:"-"`
}

func (e *CompileError) Error() string {
	lines := make([]string, len(e.Diagnostics))
	for i, d := range e.Diagnostics {
		lines[i] = fmt.Sprintf("%s:%d:%d: %s: %s", d.Module, d.Line, d.Col, d.Code, d.Message)
	}
	return "morrow: " + strings.Join(lines, "\n")
}

// ErrClosed reports a call on a closed Program.
var ErrClosed = errors.New("morrow: program is closed")

// HostFunc answers one extern call. It may charge extra fuel for the work it did. An error
// ends the run with a HostError trap. The function may call Morrow again.
type HostFunc func(ctx context.Context, args []Value) (reply Value, fuel uint64, err error)

// Program is a compiled script. It is safe for concurrent use, and calls run in parallel.
type Program struct {
	bytecode []byte
	mu       sync.Mutex
	loaded   map[*engine]uint64
	runs     int
	closed   bool
}

// Compile compiles the module named root. modules maps module names to their source text.
// The standard library is always available.
func Compile(root string, modules map[string]string) (*Program, error) {
	b := binary.LittleEndian.AppendUint32(putStr(nil, root), uint32(len(modules)))
	for name, text := range modules {
		b = putStr(putStr(b, name), text)
	}
	e, err := acquire()
	if err != nil {
		return nil, err
	}
	defer e.release()
	_, status, reply, err := e.do(request{op: opCompile}, b)
	switch {
	case err != nil:
		return nil, err
	case status == statusOK:
		return &Program{bytecode: reply, loaded: map[*engine]uint64{}}, nil
	case status == statusDiagnostics:
		bad := &CompileError{JSON: string(reply)}
		if err := json.Unmarshal(reply, bad); err != nil {
			return nil, fmt.Errorf("morrow: read diagnostics: %w", err)
		}
		return nil, bad
	}
	return nil, errors.New("morrow: invalid module name or text")
}

// Load reads bytecode from Encode or `morrow build`.
func Load(bytecode []byte) (*Program, error) {
	p := &Program{bytecode: append([]byte{}, bytecode...), loaded: map[*engine]uint64{}}
	e, err := acquire()
	if err != nil {
		return nil, err
	}
	defer e.release()
	if _, err := p.open(e); err != nil {
		return nil, err
	}
	p.done(e)
	return p, nil
}

// Encode returns the program's bytecode.
func (p *Program) Encode() []byte { return append([]byte{}, p.bytecode...) }

// Close frees the program once its current runs finish. Later calls return ErrClosed.
func (p *Program) Close() {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.closed = true
	p.free()
}

func (p *Program) free() {
	if !p.closed || p.runs > 0 {
		return
	}
	for e, handle := range p.loaded {
		_, _, _, _ = e.do(request{op: opFreeProgram, handle: handle}, nil)
	}
	p.loaded = nil
}

// open returns the program's handle on e, loading it on first use there.
func (p *Program) open(e *engine) (uint64, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed {
		return 0, ErrClosed
	}
	handle, ok := p.loaded[e]
	if !ok {
		maps.DeleteFunc(p.loaded, func(e *engine, _ uint64) bool { return e.stopped.Load() })
		r, status, _, err := e.do(request{op: opLoad}, p.bytecode)
		if err != nil {
			return 0, err
		} else if status != statusOK {
			return 0, errors.New("morrow: invalid bytecode")
		}
		handle = r.handle
		p.loaded[e] = handle
	}
	p.runs++
	return handle, nil
}

func (p *Program) done(e *engine) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.runs--
	if e.stopped.Load() {
		delete(p.loaded, e)
	}
	p.free()
}

// Result is the outcome of a finished call.
type Result struct {
	Value Value
	Text  string // the value as Morrow prints it
	Stats Stats
}

// slice bounds the fuel spent in one entry into the image, about 0.1 ms of work. Go cannot
// stop the world for garbage collection during an entry.
const slice = 100_000

// Call runs one export. hosts maps qualified extern names to Go functions and may be nil.
// The error is a *Trap if Morrow stopped the run, or ctx.Err() if ctx ended first.
func (p *Program) Call(ctx context.Context, export string, args []Value, hosts map[string]HostFunc, limits Limits) (*Result, error) {
	return p.call(ctx, export, args, hosts, limits, slice)
}

func (p *Program) call(ctx context.Context, export string, args []Value, hosts map[string]HostFunc, limits Limits, slice uint64) (*Result, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	e, err := acquire()
	if err != nil {
		return nil, err
	}
	defer e.release()
	program, err := p.open(e)
	if err != nil {
		return nil, err
	}
	defer p.done(e)

	var (
		run      uint64
		status   uint32
		res      *Result
		trapErr  error
		hostName string
		hostArgs []Value
	)
	decodeStep := func(r request, st uint32, reply []byte) {
		status = st
		switch st {
		case statusYielded:
			if run == 0 {
				run = r.handle
			}
		case statusTrap:
			run = 0
			trapErr = trap(r, reply)
		case statusOK:
			run = 0
			d := reader{reply}
			text := d.str()
			res = &Result{d.value(), text, Stats{r.fuel, r.memory}}
		case statusHostCall:
			if run == 0 {
				run = r.handle
			}
			d := reader{reply}
			hostName = d.str()
			hostArgs = d.values()
		}
	}

	if err := e.doEncodeView(request{op: opCall, handle: program,
		fuel: limits.Fuel, memory: limits.MemoryBytes, depth: uint64(limits.CallDepth)},
		func(dst []byte) ([]byte, error) {
			return putValues(putStr(binary.LittleEndian.AppendUint64(dst, slice), export), args)
		}, decodeStep); err != nil {
		return nil, err
	}
	if status == statusBadRequest {
		return nil, fmt.Errorf("morrow: no export %q, or an argument is not a Morrow value", export)
	}
	if status == statusOK {
		return res, nil
	}
	if status == statusTrap {
		return nil, trapErr
	}
	defer func() {
		if run != 0 {
			_ = e.doView(request{op: opFreeRun, handle: run}, nil, nil)
		}
	}()
	for {
		if status == statusHostCall {
			answer, fuel, err := ask(ctx, hostName, hosts[hostName], hostArgs)
			if err != nil {
				return nil, err
			}
			var provStatus uint32
			if err := e.doView(request{op: opProvide, handle: run, fuel: fuel}, answer, func(r request, st uint32, reply []byte) {
				provStatus = st
				if st == statusTrap {
					run = 0
					trapErr = trap(r, reply)
				}
			}); err != nil {
				return nil, err
			}
			if provStatus == statusTrap {
				return nil, trapErr
			}
			if provStatus != statusOK {
				return nil, fmt.Errorf("morrow: host function %s returned an invalid value", hostName)
			}
		}
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		if err := e.doView(request{op: opResume, handle: run, fuel: slice}, nil, decodeStep); err != nil {
			return nil, err
		}
		switch status {
		case statusOK:
			return res, nil
		case statusTrap:
			return nil, trapErr
		}
	}
}

func ask(ctx context.Context, name string, fn HostFunc, args []Value) ([]byte, uint64, error) {
	if fn == nil {
		return nil, 0, fmt.Errorf("morrow: no host function %s", name)
	}
	v, fuel, err := fn(ctx, args)
	if err != nil {
		return putStr([]byte{1}, err.Error()), fuel, nil
	}
	answer, err := putValue([]byte{0}, v)
	if err != nil {
		return nil, 0, fmt.Errorf("morrow: host function %s: %w", name, err)
	}
	return answer, fuel, nil
}

func trap(r request, reply []byte) error {
	d := reader{reply}
	t := &Trap{Kind: d.str(), JSON: d.str(), Stats: Stats{r.fuel, r.memory}}
	var body struct {
		Message string `json:"message"`
	}
	if json.Unmarshal([]byte(t.JSON), &body) == nil {
		t.Message = body.Message
	}
	return t
}
