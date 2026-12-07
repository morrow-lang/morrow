// Package morrow embeds the Morrow scripting language through its C99 ABI
// (c/include/morrow.h).
//
// Every handle type owns a C handle and must be released with Close. Values
// passed into a container constructor (Push, InsertInt, InsertStr, Record,
// Variant) are consumed and must not be closed afterwards. ValueRef is a
// borrowed view that stays valid until the owning Value is closed or mutated.
//
// Handles are not safe for concurrent use; use one VM per goroutine.
package morrow

/*
#cgo CFLAGS: -I${SRCDIR}/../c/include
#cgo linux LDFLAGS: -lpthread -ldl -lm
#include <stdlib.h>
#include "morrow.h"

morrow_status morrow_go_host_trampoline(void *userdata, morrow_call *call,
                                        const morrow_value *const *args, size_t argc,
                                        morrow_value **out_result);
void morrow_go_drop_handle(void *userdata);
*/
import "C"

import (
	"errors"
	"fmt"
	"runtime/cgo"
	"unsafe"
)

// ABIVersion reports the ABI version of the linked library.
func ABIVersion() uint32 { return uint32(C.morrow_abi_version()) }

// HeaderABIVersion is the ABI version this binding was compiled against.
const HeaderABIVersion = uint32(C.MORROW_ABI_VERSION)

// Sentinel errors, one per morrow_status. Use errors.Is to test for them.
var (
	ErrInvalidArg  = errors.New("morrow: invalid argument")
	ErrCompile     = errors.New("morrow: compile error")
	ErrLink        = errors.New("morrow: link error")
	ErrTrap        = errors.New("morrow: trap")
	ErrType        = errors.New("morrow: type mismatch")
	ErrNotFound    = errors.New("morrow: not found")
	ErrReentrant   = errors.New("morrow: re-entrant VM call")
	ErrBadBytecode = errors.New("morrow: bad bytecode")
	ErrUTF8        = errors.New("morrow: invalid UTF-8")
	ErrNonFinite   = errors.New("morrow: non-finite float")
	ErrInternal    = errors.New("morrow: internal error")
)

func statusErr(op string, status C.morrow_status) error {
	var base error
	switch status {
	case C.MORROW_OK:
		return nil
	case C.MORROW_ERR_INVALID_ARG:
		base = ErrInvalidArg
	case C.MORROW_ERR_COMPILE:
		base = ErrCompile
	case C.MORROW_ERR_LINK:
		base = ErrLink
	case C.MORROW_ERR_TRAP:
		base = ErrTrap
	case C.MORROW_ERR_TYPE:
		base = ErrType
	case C.MORROW_ERR_NOT_FOUND:
		base = ErrNotFound
	case C.MORROW_ERR_REENTRANT:
		base = ErrReentrant
	case C.MORROW_ERR_BAD_BYTECODE:
		base = ErrBadBytecode
	case C.MORROW_ERR_UTF8:
		base = ErrUTF8
	case C.MORROW_ERR_NON_FINITE:
		base = ErrNonFinite
	default:
		base = ErrInternal
	}
	return fmt.Errorf("%s: %w", op, base)
}

// cstr borrows a Go string as a morrow_str for the duration of one call.
// The library copies what it keeps, so the pointer is never retained.
func cstr(s string) C.morrow_str {
	return C.morrow_str{ptr: (*C.char)(unsafe.Pointer(unsafe.StringData(s))), len: C.size_t(len(s))}
}

// gostr copies a borrowed morrow_str into a Go string.
func gostr(s C.morrow_str) string {
	if s.len == 0 {
		return ""
	}
	return C.GoStringN(s.ptr, C.int(s.len))
}

func takeBuffer(buf *C.morrow_buffer) []byte {
	defer C.morrow_buffer_free(buf)
	view := C.morrow_buffer_bytes(buf)
	if view.len == 0 {
		return []byte{}
	}
	return C.GoBytes(unsafe.Pointer(view.ptr), C.int(view.len))
}

// Limits are per-call resource budgets.
type Limits struct {
	Fuel        uint64
	MemoryBytes uint64
	CallDepth   uint32
}

// DefaultLimits matches the library defaults.
var DefaultLimits = Limits{Fuel: 100_000, MemoryBytes: 1024 * 1024, CallDepth: 64}

// Stats are deterministic resource counters of one call.
type Stats struct {
	FuelUsed uint64
	MemPeak  uint64
}

func statsOf(s C.morrow_stats) Stats {
	return Stats{FuelUsed: uint64(s.fuel_used), MemPeak: uint64(s.mem_peak)}
}

// ---------------------------------------------------------------------------
// Compilation
// ---------------------------------------------------------------------------

// Sources is a set of named in-memory modules.
type Sources struct{ p *C.morrow_sources }

func NewSources() *Sources { return &Sources{p: C.morrow_sources_new()} }

func (s *Sources) Close() {
	C.morrow_sources_free(s.p)
	s.p = nil
}

// Add registers module name with source text.
func (s *Sources) Add(name, text string) error {
	return statusErr("add source", C.morrow_sources_add(s.p, cstr(name), cstr(text)))
}

// Compile compiles the set starting at root. On a compile error it returns
// the diagnostics (which the caller must Close) and an error wrapping ErrCompile.
func (s *Sources) Compile(root string) (*Program, *Diagnostics, error) {
	var program *C.morrow_program
	var diags *C.morrow_diagnostics
	status := C.morrow_compile(s.p, cstr(root), &program, &diags)
	if err := statusErr("compile", status); err != nil {
		if diags != nil {
			return nil, &Diagnostics{p: diags}, err
		}
		return nil, nil, err
	}
	return &Program{p: program}, nil, nil
}

// Diagnostics are compiler errors and warnings.
type Diagnostics struct{ p *C.morrow_diagnostics }

func (d *Diagnostics) Count() int   { return int(C.morrow_diagnostics_count(d.p)) }
func (d *Diagnostics) JSON() string { return gostr(C.morrow_diagnostics_json(d.p)) }
func (d *Diagnostics) Close() {
	C.morrow_diagnostics_free(d.p)
	d.p = nil
}

// Program is an immutable compiled program.
type Program struct{ p *C.morrow_program }

// LoadProgram decodes and validates an MRBC bytecode image.
func LoadProgram(image []byte) (*Program, error) {
	var program *C.morrow_program
	var ptr *C.uint8_t
	if len(image) > 0 {
		ptr = (*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(image)))
	}
	if err := statusErr("load program", C.morrow_program_load(ptr, C.size_t(len(image)), &program)); err != nil {
		return nil, err
	}
	return &Program{p: program}, nil
}

// Encode serializes the program as an MRBC bytecode image.
func (p *Program) Encode() ([]byte, error) {
	var buf *C.morrow_buffer
	if err := statusErr("encode program", C.morrow_program_encode(p.p, &buf)); err != nil {
		return nil, err
	}
	return takeBuffer(buf), nil
}

func (p *Program) LogicalSize() uint64 { return uint64(C.morrow_program_logical_size(p.p)) }

func (p *Program) Close() {
	C.morrow_program_free(p.p)
	p.p = nil
}

// ---------------------------------------------------------------------------
// Linking
// ---------------------------------------------------------------------------

// Call is the context of one running host function call.
type Call struct {
	p          *C.morrow_call
	messageSet bool
}

// ChargeFuel charges extra fuel. It returns an error wrapping ErrTrap once
// the budget is exhausted; the VM then traps with OutOfFuel.
func (c *Call) ChargeFuel(amount uint64) error {
	return statusErr("charge fuel", C.morrow_call_charge_fuel(c.p, C.uint64_t(amount)))
}

// SetError sets the HostError trap message used when the function fails.
func (c *Call) SetError(message string) {
	c.messageSet = true
	C.morrow_call_set_error(c.p, cstr(message))
}

// HostFunc implements a Morrow `extern fn`. It returns an owned Value whose
// ownership moves to the VM, or an error that becomes a HostError trap. The
// error text is the trap message unless the function called SetError.
type HostFunc func(call *Call, args []ValueRef) (*Value, error)

// Linker is a registry of host functions.
type Linker struct{ p *C.morrow_linker }

func NewLinker() *Linker { return &Linker{p: C.morrow_linker_new()} }

func (l *Linker) Close() {
	C.morrow_linker_free(l.p)
	l.p = nil
}

// Bind binds fn to qualified_name, for example "zdeck.git_branches".
//
// The function is held in a runtime/cgo.Handle that is deleted once the
// linker and every instance using the binding are closed.
func (l *Linker) Bind(qualifiedName string, fn HostFunc) error {
	if fn == nil {
		return fmt.Errorf("bind %s: %w", qualifiedName, ErrInvalidArg)
	}
	// The handle lives in C memory so the C side never holds a Go pointer.
	slot := (*cgo.Handle)(C.malloc(C.size_t(unsafe.Sizeof(cgo.Handle(0)))))
	*slot = cgo.NewHandle(fn)
	// The library takes ownership of the slot even on failure and then calls
	// morrow_go_drop_handle before returning.
	status := C.morrow_linker_bind(
		l.p,
		cstr(qualifiedName),
		C.morrow_host_fn(C.morrow_go_host_trampoline),
		unsafe.Pointer(slot),
		C.morrow_drop_fn(C.morrow_go_drop_handle),
	)
	return statusErr("bind "+qualifiedName, status)
}

// Instantiate links program against the bound host functions.
func (l *Linker) Instantiate(program *Program) (*Instance, error) {
	var instance *C.morrow_instance
	if err := statusErr("instantiate", C.morrow_linker_instantiate(l.p, program.p, &instance)); err != nil {
		return nil, err
	}
	return &Instance{p: instance}, nil
}

// Instance is a program linked against host functions.
type Instance struct{ p *C.morrow_instance }

func (i *Instance) Close() {
	C.morrow_instance_free(i.p)
	i.p = nil
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

// TrapKind is the category of a runtime trap.
type TrapKind uint32

const (
	TrapNone              TrapKind = C.MORROW_TRAP_NONE
	TrapOutOfFuel         TrapKind = C.MORROW_TRAP_OUT_OF_FUEL
	TrapOutOfMemory       TrapKind = C.MORROW_TRAP_OUT_OF_MEMORY
	TrapCallDepthExceeded TrapKind = C.MORROW_TRAP_CALL_DEPTH_EXCEEDED
	TrapIntegerOverflow   TrapKind = C.MORROW_TRAP_INTEGER_OVERFLOW
	TrapDivisionByZero    TrapKind = C.MORROW_TRAP_DIVISION_BY_ZERO
	TrapFloatNotFinite    TrapKind = C.MORROW_TRAP_FLOAT_NOT_FINITE
	TrapIndexOutOfBounds  TrapKind = C.MORROW_TRAP_INDEX_OUT_OF_BOUNDS
	TrapKeyNotFound       TrapKind = C.MORROW_TRAP_KEY_NOT_FOUND
	TrapHostError         TrapKind = C.MORROW_TRAP_HOST_ERROR
	TrapHostTypeMismatch  TrapKind = C.MORROW_TRAP_HOST_TYPE_MISMATCH
	TrapBadBytecode       TrapKind = C.MORROW_TRAP_BAD_BYTECODE
)

// Trap is a runtime trap. It is returned as an error and wraps ErrTrap.
type Trap struct {
	Kind    TrapKind
	Message string
	JSON    string
	Stats   Stats
}

func (t *Trap) Error() string { return "morrow: trap: " + t.Message }
func (t *Trap) Unwrap() error { return ErrTrap }

// VM is a reusable virtual machine. It must not be used from more than one
// goroutine at a time.
type VM struct{ p *C.morrow_vm }

func NewVM() *VM { return &VM{p: C.morrow_vm_new()} }

func (vm *VM) Close() {
	C.morrow_vm_free(vm.p)
	vm.p = nil
}

// Call runs export on instance. args are borrowed. A nil limits uses the
// library defaults. A trap is returned as a *Trap error.
func (vm *VM) Call(instance *Instance, export string, args []ValueRef, limits *Limits) (*Value, Stats, error) {
	var argv **C.morrow_value
	if len(args) > 0 {
		ptrs := make([]*C.morrow_value, len(args))
		for i, a := range args {
			ptrs[i] = a.p
		}
		argv = &ptrs[0]
	}
	var climits *C.morrow_limits
	if limits != nil {
		climits = &C.morrow_limits{
			fuel:         C.uint64_t(limits.Fuel),
			memory_bytes: C.uint64_t(limits.MemoryBytes),
			call_depth:   C.uint32_t(limits.CallDepth),
		}
	}
	var result *C.morrow_value
	var trap *C.morrow_trap
	var stats C.morrow_stats
	status := C.morrow_vm_call(vm.p, instance.p, cstr(export),
		(**C.morrow_value)(unsafe.Pointer(argv)), C.size_t(len(args)),
		climits, &result, &trap, &stats)
	if status == C.MORROW_ERR_TRAP && trap != nil {
		defer C.morrow_trap_free(trap)
		return nil, statsOf(stats), &Trap{
			Kind:    TrapKind(C.morrow_trap_kind_get(trap)),
			Message: gostr(C.morrow_trap_message(trap)),
			JSON:    gostr(C.morrow_trap_json(trap)),
			Stats:   statsOf(C.morrow_trap_stats(trap)),
		}
	}
	if err := statusErr("call "+export, status); err != nil {
		return nil, Stats{}, err
	}
	return &Value{p: result}, statsOf(stats), nil
}
