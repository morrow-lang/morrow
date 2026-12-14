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
	"encoding/json"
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
	ErrBadState    = errors.New("morrow: bad state")
	ErrCheckpoint  = errors.New("morrow: invalid checkpoint")
	ErrConfig      = errors.New("morrow: configuration rejected")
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
	case C.MORROW_ERR_BAD_STATE:
		base = ErrBadState
	case C.MORROW_ERR_CHECKPOINT:
		base = ErrCheckpoint
	case C.MORROW_ERR_CONFIG:
		base = ErrConfig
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

// SchemaJSON returns the program's canonical capability manifest: every export
// with the externs it may call, every extern, every user type, and the SHA-256
// of the bytecode image.
func (p *Program) SchemaJSON() ([]byte, error) {
	var buf *C.morrow_buffer
	if err := statusErr("schema json", C.morrow_program_schema_json(p.p, &buf)); err != nil {
		return nil, err
	}
	return takeBuffer(buf), nil
}

// ReachesJSON returns the sorted qualified names of the externs export can
// reach, as a JSON array. Unknown exports fail with ErrNotFound.
func (p *Program) ReachesJSON(export string) ([]byte, error) {
	var buf *C.morrow_buffer
	if err := statusErr("reaches json "+export, C.morrow_program_reaches_json(p.p, cstr(export), &buf)); err != nil {
		return nil, err
	}
	return takeBuffer(buf), nil
}

// Reaches is ReachesJSON decoded into a slice.
func (p *Program) Reaches(export string) ([]string, error) {
	data, err := p.ReachesJSON(export)
	if err != nil {
		return nil, err
	}
	names := []string{}
	if err := json.Unmarshal(data, &names); err != nil {
		return nil, fmt.Errorf("reaches %s: %w", export, err)
	}
	return names, nil
}

// ReplayJSON replays a recorded transcript offline against p and returns the
// JSON replay report. Divergence returns an error wrapping ErrBadState.
func (p *Program) ReplayJSON(transcriptJSON []byte) ([]byte, error) {
	var buf *C.morrow_buffer
	status := C.morrow_replay_json(p.p, cstr(string(transcriptJSON)), &buf)
	if status != C.MORROW_OK {
		if detail := gostr(C.morrow_last_error()); detail != "" {
			return nil, fmt.Errorf("replay (%s): %w", detail, statusErr("replay", status))
		}
		return nil, statusErr("replay", status)
	}
	return takeBuffer(buf), nil
}

// VerifyContract checks the program against a contract manifest generated by
// `morrow bindgen` (its ContractJSON constant). A mismatch returns an error that wraps
// ErrLink and names the first violation; a malformed manifest wraps ErrInvalidArg.
func (p *Program) VerifyContract(contractJSON string) error {
	status := C.morrow_program_verify_contract_json(p.p, cstr(contractJSON))
	if status == C.MORROW_OK {
		return nil
	}
	if detail := gostr(C.morrow_last_error()); detail != "" {
		return fmt.Errorf("%s: %w", detail, statusErr("verify contract", status))
	}
	return statusErr("verify contract", status)
}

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

// Defer declares qualifiedName as a deferred extern. It needs no Go callback:
// a stepped run (Start and Resume) stops with StepHostCall when the plugin
// calls it, and the host answers with Provide or ProvideError. A blocking Call
// that reaches a deferred extern traps with TrapHostError.
func (l *Linker) Defer(qualifiedName string) error {
	return statusErr("defer "+qualifiedName, C.morrow_linker_defer(l.p, cstr(qualifiedName)))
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
	TrapAssertionFailed   TrapKind = C.MORROW_TRAP_ASSERTION_FAILED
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

// argv converts borrowed arguments into a C pointer array. The slice is Go
// memory that holds only C pointers, so it may be passed for one call.
func argv(args []ValueRef) (**C.morrow_value, C.size_t) {
	if len(args) == 0 {
		return nil, 0
	}
	ptrs := make([]*C.morrow_value, len(args))
	for i, a := range args {
		ptrs[i] = a.p
	}
	return &ptrs[0], C.size_t(len(args))
}

func climits(limits *Limits) *C.morrow_limits {
	if limits == nil {
		return nil
	}
	return &C.morrow_limits{
		fuel:         C.uint64_t(limits.Fuel),
		memory_bytes: C.uint64_t(limits.MemoryBytes),
		call_depth:   C.uint32_t(limits.CallDepth),
	}
}

// takeTrap copies a trap into Go and frees the C handle.
func takeTrap(trap *C.morrow_trap) *Trap {
	defer C.morrow_trap_free(trap)
	return &Trap{
		Kind:    TrapKind(C.morrow_trap_kind_get(trap)),
		Message: gostr(C.morrow_trap_message(trap)),
		JSON:    gostr(C.morrow_trap_json(trap)),
		Stats:   statsOf(C.morrow_trap_stats(trap)),
	}
}

// Call runs export on instance. args are borrowed. A nil limits uses the
// library defaults. A trap is returned as a *Trap error.
func (vm *VM) Call(instance *Instance, export string, args []ValueRef, limits *Limits) (*Value, Stats, error) {
	ptrs, argc := argv(args)
	var result *C.morrow_value
	var trap *C.morrow_trap
	var stats C.morrow_stats
	status := C.morrow_vm_call(vm.p, instance.p, cstr(export), ptrs, argc,
		climits(limits), &result, &trap, &stats)
	if status == C.MORROW_ERR_TRAP && trap != nil {
		return nil, statsOf(stats), takeTrap(trap)
	}
	if err := statusErr("call "+export, status); err != nil {
		return nil, Stats{}, err
	}
	return &Value{p: result}, statsOf(stats), nil
}

// ---------------------------------------------------------------------------
// Stepped runs
// ---------------------------------------------------------------------------

// StepKind is the outcome of one Resume slice.
type StepKind uint32

const (
	// StepDone means the run finished and Resume returned its value.
	StepDone StepKind = C.MORROW_STEP_DONE
	// StepYielded means the slice's fuel is used up; call Resume again.
	StepYielded StepKind = C.MORROW_STEP_YIELDED
	// StepHostCall means a deferred extern was called; read it with
	// PendingCall and answer with Provide or ProvideError.
	StepHostCall StepKind = C.MORROW_STEP_HOST_CALL
)

// Start begins a stepped run of export without executing any instruction.
// args are borrowed. A nil limits uses the library defaults; the fuel limit
// covers the whole run. The VM keeps its own reference to instance, so the
// instance may be closed while the run is suspended. A trap while importing
// the arguments is returned as a *Trap error and leaves no run behind.
func (vm *VM) Start(instance *Instance, export string, args []ValueRef, limits *Limits) error {
	ptrs, argc := argv(args)
	var trap *C.morrow_trap
	status := C.morrow_vm_start(vm.p, instance.p, cstr(export), ptrs, argc, climits(limits), &trap)
	if status == C.MORROW_ERR_TRAP && trap != nil {
		return takeTrap(trap)
	}
	return statusErr("start "+export, status)
}

// Resume runs the active run until it finishes, traps, calls a deferred
// extern, or has used at least sliceFuel fuel in this slice. The value and
// stats are set only for StepDone. A trap ends the run and is returned as a
// *Trap error; this includes a trap caused by the previous Provide.
func (vm *VM) Resume(sliceFuel uint64) (StepKind, *Value, Stats, error) {
	var kind C.morrow_step_kind
	var result *C.morrow_value
	var trap *C.morrow_trap
	var stats C.morrow_stats
	status := C.morrow_vm_resume(vm.p, C.uint64_t(sliceFuel), &kind, &result, &trap, &stats)
	if status == C.MORROW_ERR_TRAP && trap != nil {
		return StepDone, nil, statsOf(stats), takeTrap(trap)
	}
	if err := statusErr("resume", status); err != nil {
		return StepDone, nil, Stats{}, err
	}
	if StepKind(kind) == StepDone {
		return StepDone, &Value{p: result}, statsOf(stats), nil
	}
	return StepKind(kind), nil, Stats{}, nil
}

// PendingCall reports the deferred extern the run is waiting on. The
// arguments are borrowed from the VM and stay valid until the next Provide,
// ProvideError, Cancel, or Close. It fails with ErrInvalidArg when no host
// call is pending.
func (vm *VM) PendingCall() (string, []ValueRef, error) {
	var name C.morrow_str
	var args **C.morrow_value
	var argc C.size_t
	if err := statusErr("pending call", C.morrow_vm_pending_call(vm.p, &name, &args, &argc)); err != nil {
		return "", nil, err
	}
	refs := make([]ValueRef, int(argc))
	if argc > 0 {
		for i, p := range unsafe.Slice(args, int(argc)) {
			refs[i] = ValueRef{p: p}
		}
	}
	return gostr(name), refs, nil
}

// Provide answers the pending deferred call with reply, which is consumed
// even on failure. hostFuel is charged as if a callback had called
// Call.ChargeFuel. An error wrapping ErrTrap means the run trapped (for
// example on a reply of the wrong type); the next Resume returns the *Trap.
func (vm *VM) Provide(reply *Value, hostFuel uint64) error {
	var p *C.morrow_value
	if reply != nil {
		p = reply.release()
	}
	return statusErr("provide", C.morrow_vm_provide(vm.p, p, C.uint64_t(hostFuel)))
}

// ProvideError fails the pending deferred call with a HostError trap carrying
// message. It returns an error wrapping ErrTrap; the next Resume returns the
// *Trap.
func (vm *VM) ProvideError(message string) error {
	return statusErr("provide error", C.morrow_vm_provide_error(vm.p, cstr(message)))
}

// Cancel abandons the active run, if any, and releases everything it holds.
func (vm *VM) Cancel() {
	C.morrow_vm_cancel(vm.p)
}

// SetRecording enables or disables flight recording for subsequent runs on vm.
func (vm *VM) SetRecording(enabled bool) error {
	return statusErr("set recording", C.morrow_vm_set_recording(vm.p, C.bool(enabled)))
}

// TakeTranscriptJSON takes the latest completed transcript JSON from vm.
// Returns an error wrapping ErrNotFound when no transcript is available.
func (vm *VM) TakeTranscriptJSON() ([]byte, error) {
	var buf *C.morrow_buffer
	if err := statusErr("take transcript json", C.morrow_vm_take_transcript_json(vm.p, &buf)); err != nil {
		return nil, err
	}
	return takeBuffer(buf), nil
}
