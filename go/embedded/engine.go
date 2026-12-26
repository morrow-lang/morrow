//go:build (linux || darwin) && (amd64 || arm64)

package morrow

import (
	"errors"
	"fmt"
	"runtime"
	"slices"
	"sync"
	"sync/atomic"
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
	host                [2]uint64 // written by enter
	entry               [2]uint64 // written by the image
	spare               uint64    // freed bytes the arena holds, written by the image
}

const (
	opInit = iota
	opCompile
	opCall
	opResume
	opProvide
	opFreeRun
	opFreeProgram
	opLoad
	opPanic
)

const (
	statusOK = iota
	statusYielded
	statusHostCall
	statusTrap
	statusDiagnostics
	statusBadRequest
	statusStopped
)

const (
	stackSize = 8 << 20
	keepSpare = 64 << 20 // an idle engine that holds more freed memory than this is discarded
	reqSpace  = 4096
	reqOffset = 128 // the request comes first, then a buffer for small inputs
)

// The request must fit in front of the input buffer.
var _ [reqOffset - unsafe.Sizeof(request{})]byte

// arenaSize is reserved address space, which the OS commits as it is used. Morrow caps every
// run at 64 MiB, and the largest such run we measured used 297 MiB here. Tests lower it.
var arenaSize = 1 << 30

// ErrEngine reports that Morrow's engine ran out of its 1 GiB of memory or failed
// internally. Every run on that engine ends with this error. Later calls use a new engine.
var ErrEngine = errors.New("morrow: engine out of memory or failed internally")

// engine is one mapped copy of the image with its own stack and memory. The lock covers all
// three, so an engine serves one request at a time.
type engine struct {
	mu           sync.Mutex
	stopped      atomic.Bool
	stack, entry uintptr
	req          *request
	inBuf        []byte
	maps         [][]byte
	runs         int // guarded by pool
	spare        atomic.Uint64
}

type engines struct {
	sync.Mutex
	engines []*engine
}

var pool engines

// remove needs the lock.
func (p *engines) remove(e *engine) {
	p.engines = slices.DeleteFunc(p.engines, func(other *engine) bool { return other == e })
}

// acquire picks the least busy engine. It starts another one when all are busy, up to one
// per CPU that Go may use.
func acquire() (*engine, error) {
	pool.Lock()
	defer pool.Unlock()
	var best *engine
	for _, e := range pool.engines {
		if best == nil || e.runs < best.runs {
			best = e
		}
	}
	if best == nil || best.runs > 0 && len(pool.engines) < runtime.GOMAXPROCS(0) {
		e, err := newEngine()
		if err == nil {
			pool.engines = append(pool.engines, e)
			best = e
		} else if best == nil {
			return nil, err
		}
	}
	best.runs++
	return best, nil
}

// release ends one use. The arena keeps freed memory, so an engine that holds much of it is
// discarded once nothing runs there. That returns the memory to the OS.
func (e *engine) release() {
	pool.Lock()
	e.runs--
	discard := e.runs == 0 && e.spare.Load() > keepSpare
	if discard {
		pool.remove(e)
	}
	pool.Unlock()
	if discard {
		e.mu.Lock()
		defer e.mu.Unlock()
		if !e.stopped.Load() {
			e.stopped.Store(true)
			e.unmap()
		}
	}
}

func newEngine() (*engine, error) {
	e := &engine{}
	if err := e.start(); err != nil {
		e.unmap()
		return nil, fmt.Errorf("morrow: start engine: %w", err)
	}
	return e, nil
}

func (e *engine) start() (err error) {
	if e.entry, err = e.load(); err != nil {
		return err
	}
	stack, err := e.reserve(stackSize, 0)
	if err != nil {
		return err
	}
	// The lowest page faults, so running out of stack stops the process.
	if err = syscall.Mprotect(stack[:syscall.Getpagesize()], syscall.PROT_NONE); err != nil {
		return err
	}
	arena, err := e.reserve(arenaSize, 0)
	if err != nil {
		return err
	}
	e.req = (*request)(unsafe.Pointer(&stack[stackSize-reqSpace]))
	e.inBuf = stack[stackSize-reqSpace+reqOffset : stackSize]
	e.stack = uintptr(unsafe.Pointer(e.req)) &^ 15
	*e.req = request{op: opInit, input: uintptr(unsafe.Pointer(&arena[0])), inputLen: uintptr(arenaSize)}
	enter(e.stack, uintptr(unsafe.Pointer(e.req)), e.entry)
	return nil
}

func (e *engine) reserve(size, flags int) ([]byte, error) {
	mem, err := syscall.Mmap(-1, 0, size, syscall.PROT_READ|syscall.PROT_WRITE,
		syscall.MAP_PRIVATE|syscall.MAP_ANON|syscall.MAP_NORESERVE|flags)
	if err == nil {
		e.maps = append(e.maps, mem)
	}
	return mem, err
}

func (e *engine) unmap() {
	for _, mem := range e.maps {
		_ = syscall.Munmap(mem)
	}
	e.maps, e.req, e.inBuf = nil, nil, nil
}

// doView sends one request and invokes view with a borrowed slice of the engine's reply
// buffer while e.mu is held. The error is nil or ErrEngine.
func (e *engine) doView(q request, input []byte, view func(r request, status uint32, reply []byte)) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.stopped.Load() {
		return ErrEngine
	}
	if len(input) > 0 {
		if len(input) <= len(e.inBuf) {
			copy(e.inBuf, input)
			q.input, q.inputLen = uintptr(unsafe.Pointer(&e.inBuf[0])), uintptr(len(input))
		} else {
			var pin runtime.Pinner
			pin.Pin(&input[0])
			defer pin.Unpin()
			q.input, q.inputLen = uintptr(unsafe.Pointer(&input[0])), uintptr(len(input))
		}
	}
	return e.enterLocked(q, view)
}

// doEncodeView encodes the request input directly into the engine's pinned scratch buffer
// while e.mu is held, falling back to pinning if encoding grows past the scratch capacity.
func (e *engine) doEncodeView(q request, encode func(dst []byte) ([]byte, error), view func(r request, status uint32, reply []byte)) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.stopped.Load() {
		return ErrEngine
	}
	input, err := encode(e.inBuf[:0])
	if err != nil {
		return err
	}
	if len(input) > 0 {
		if cap(input) == len(e.inBuf) && &input[0] == &e.inBuf[0] {
			q.input, q.inputLen = uintptr(unsafe.Pointer(&e.inBuf[0])), uintptr(len(input))
		} else {
			var pin runtime.Pinner
			pin.Pin(&input[0])
			defer pin.Unpin()
			q.input, q.inputLen = uintptr(unsafe.Pointer(&input[0])), uintptr(len(input))
		}
	}
	return e.enterLocked(q, view)
}

func (e *engine) enterLocked(q request, view func(r request, status uint32, reply []byte)) error {
	*e.req = q
	status := enter(e.stack, uintptr(unsafe.Pointer(e.req)), e.entry)
	if status == statusStopped {
		e.stop()
		return ErrEngine
	}
	r := *e.req
	e.spare.Store(r.spare)
	var reply []byte
	if r.output != 0 {
		reply = unsafe.Slice(*(**byte)(unsafe.Pointer(&r.output)), r.outputLen)
	}
	if view != nil {
		view(r, status, reply)
	}
	return nil
}

// do sends one request and copies its reply out of the engine's memory. The error is nil
// or ErrEngine.
func (e *engine) do(q request, input []byte) (request, uint32, []byte, error) {
	var (
		r      request
		status uint32
		reply  []byte
	)
	err := e.doView(q, input, func(got request, st uint32, raw []byte) {
		r, status = got, st
		if len(raw) > 0 {
			reply = append([]byte{}, raw...)
		}
	})
	if err != nil {
		return request{}, statusStopped, nil, err
	}
	return r, status, reply, nil
}

// stop discards an engine whose memory can no longer be trusted.
func (e *engine) stop() {
	e.stopped.Store(true)
	e.unmap()
	pool.Lock()
	defer pool.Unlock()
	pool.remove(e)
}
