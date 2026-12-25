//go:build (linux || darwin) && (amd64 || arm64)

// Package morrow runs the Rust Morrow compiler and VM from Go without cgo.
//
// It is an experiment. See README.md.
package morrow

import (
	"errors"
	"fmt"
	"runtime"
	"sync"
	"syscall"
	"unsafe"
)

//go:noescape
func enter(stack, request, entry uintptr) uint32

// request mirrors `Request` in image/src/lib.rs.
type request struct {
	op, handle          uint64
	input, inputLen     uintptr
	output, outputLen   uintptr
	fuel, memory, depth uint64
}

const (
	opInit = iota
	opCompile
	opStart
	opResume
	opProvide
	opFreeBuffer
	opFreeRun
	opFreeProgram
	opLoad
	opEncode
)

const (
	ok = iota
	yielded
	hostCall
	trapped
	diagnostics
)

const (
	stackSize = 8 << 20
	arenaSize = 256 << 20 // reserved address space, committed by the OS as it is used
	reqSpace  = 1024
)

// engine is the one loaded image. The lock covers its allocator, stack and request.
var engine struct {
	sync.Mutex
	once         sync.Once
	err          error
	stack, entry uintptr
	req          *request
}

func boot() error {
	e := &engine
	e.once.Do(func() {
		if e.entry, e.err = load(); e.err != nil {
			return
		}
		var stack, arena []byte
		if stack, e.err = reserve(stackSize); e.err != nil {
			return
		}
		// The lowest page faults, so running out of stack stops the process.
		if e.err = syscall.Mprotect(stack[:syscall.Getpagesize()], syscall.PROT_NONE); e.err != nil {
			return
		}
		if arena, e.err = reserve(arenaSize); e.err != nil {
			return
		}
		e.req = (*request)(unsafe.Pointer(&stack[stackSize-reqSpace]))
		e.stack = uintptr(unsafe.Pointer(e.req)) &^ 15
		*e.req = request{op: opInit, input: uintptr(unsafe.Pointer(&arena[0])), inputLen: arenaSize}
		enter(e.stack, uintptr(unsafe.Pointer(e.req)), e.entry)
	})
	return e.err
}

// do sends one request and copies its reply out of the image's memory.
func do(q request, input []byte) (request, uint32, []byte) {
	e := &engine
	e.Lock()
	defer e.Unlock()
	var pin runtime.Pinner
	defer pin.Unpin()
	if len(input) > 0 {
		pin.Pin(&input[0])
		q.input, q.inputLen = uintptr(unsafe.Pointer(&input[0])), uintptr(len(input))
	}
	*e.req = q
	status := enter(e.stack, uintptr(unsafe.Pointer(e.req)), e.entry)
	r := *e.req
	if r.output == 0 {
		return r, status, nil
	}
	reply := append([]byte{}, unsafe.Slice(*(**byte)(unsafe.Pointer(&r.output)), r.outputLen)...)
	*e.req = request{op: opFreeBuffer, output: r.output, outputLen: r.outputLen}
	enter(e.stack, uintptr(unsafe.Pointer(e.req)), e.entry)
	return r, status, reply
}

type Limits struct {
	Fuel, Memory uint64
	Depth        uint32
	// Slice bounds the fuel spent in one call into the image. Go cannot stop the world for
	// garbage collection during such a call. Zero means 100,000.
	Slice uint64
}
type Stats struct{ Fuel, Memory uint64 }

// Trap is a failed run.
type Trap struct{ Kind, JSON string }

func (t *Trap) Error() string { return "morrow: " + t.Kind }

// CompileError lists one `CODE: message` per line.
type CompileError struct{ Diagnostics string }

func (e *CompileError) Error() string { return "morrow: " + e.Diagnostics }

// HostFunc answers one extern call and may charge extra fuel.
type HostFunc func(args []Value) (reply Value, fuel uint64, err error)

type Program struct{ handle uint64 }

func Compile(root string, modules map[string]string) (*Program, error) {
	if err := boot(); err != nil {
		return nil, err
	}
	b := putStr(nil, root)
	b = append(b, byte(len(modules)), byte(len(modules)>>8), 0, 0)
	for name, text := range modules {
		b = putStr(putStr(b, name), text)
	}
	r, status, reply := do(request{op: opCompile}, b)
	switch status {
	case ok:
		return &Program{r.handle}, nil
	case diagnostics:
		return nil, &CompileError{string(reply)}
	}
	return nil, errors.New("morrow: invalid sources")
}

// Load reads a bytecode image made by Encode or `morrow build`.
func Load(bytecode []byte) (*Program, error) {
	if err := boot(); err != nil {
		return nil, err
	}
	r, status, _ := do(request{op: opLoad}, bytecode)
	if status != ok {
		return nil, errors.New("morrow: invalid bytecode")
	}
	return &Program{r.handle}, nil
}

func (p *Program) Encode() []byte {
	_, _, reply := do(request{op: opEncode, handle: p.handle}, nil)
	return reply
}

// Close frees the program. No run may still use it.
func (p *Program) Close() { do(request{op: opFreeProgram, handle: p.handle}, nil) }

func trap(r request, reply []byte) (Stats, error) {
	d := reader{reply}
	return Stats{r.fuel, r.memory}, &Trap{d.str(), d.str()}
}

// Call runs one export to completion and returns its value and canonical text.
func (p *Program) Call(export string, args []Value, hosts map[string]HostFunc, l Limits) (Value, string, Stats, error) {
	if l.Slice == 0 {
		l.Slice = 100_000
	}
	b, err := putValues(putStr(nil, export), args)
	if err != nil {
		return nil, "", Stats{}, err
	}
	r, status, reply := do(request{op: opStart, handle: p.handle, fuel: l.Fuel, memory: l.Memory, depth: uint64(l.Depth)}, b)
	if status == trapped {
		s, err := trap(r, reply)
		return nil, "", s, err
	} else if status != ok {
		return nil, "", Stats{}, fmt.Errorf("morrow: cannot start %s", export)
	}
	run := r.handle
	defer do(request{op: opFreeRun, handle: run}, nil)
	for {
		r, status, reply := do(request{op: opResume, handle: run, fuel: l.Slice}, nil)
		switch status {
		case yielded:
			continue
		case trapped:
			s, err := trap(r, reply)
			return nil, "", s, err
		case ok:
			d := reader{reply}
			text := d.str()
			return d.value(), text, Stats{r.fuel, r.memory}, nil
		}
		d := reader{reply}
		name, args := d.str(), d.values()
		fn := hosts[name]
		if fn == nil {
			return nil, "", Stats{r.fuel, r.memory}, fmt.Errorf("morrow: no host function %s", name)
		}
		v, fuel, err := fn(args)
		var answer []byte
		if err != nil {
			answer = putStr([]byte{1}, err.Error())
		} else if answer, err = putValue([]byte{0}, v); err != nil {
			return nil, "", Stats{r.fuel, r.memory}, err
		}
		if r, status, reply = do(request{op: opProvide, handle: run, fuel: fuel}, answer); status == trapped {
			s, err := trap(r, reply)
			return nil, "", s, err
		}
	}
}
