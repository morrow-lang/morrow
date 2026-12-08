package morrow

import "core:c"
import "core:mem"
import "core:strings"

Trap_Info :: struct {
	kind:    Trap_Kind,
	message: string,
	json:    string,
	stats:   Stats,
}

trap_info_destroy :: proc(t: Trap_Info, allocator := context.allocator) {
	delete(t.message, allocator)
	delete(t.json, allocator)
}

@(private)
take_trap :: proc(trap: Raw_Trap, allocator := context.allocator) -> Trap_Info {
	api := ensure_loaded()
	defer if trap != nil {
		api.trap_free(trap)
	}
	return Trap_Info{
		kind    = api.trap_kind_get(trap),
		message = from_cstr_clone(api.trap_message(trap), allocator),
		json    = from_cstr_clone(api.trap_json(trap), allocator),
		stats   = api.trap_stats(trap),
	}
}

// ---------------------------------------------------------------------------
// SourceSet & Program
// ---------------------------------------------------------------------------

Source_Set :: struct {
	handle: Raw_Sources,
}

Program :: struct {
	handle: Raw_Program,
}

Compile_Result :: struct {
	program:          Program,
	diagnostics_json: string,
	status:           Status,
}

sources_new :: proc() -> Source_Set {
	api := ensure_loaded()
	return Source_Set{handle = api.sources_new()}
}

sources_destroy :: proc(s: ^Source_Set) {
	if s != nil && s.handle != nil {
		api := ensure_loaded()
		api.sources_free(s.handle)
		s.handle = nil
	}
}

sources_add :: proc(s: Source_Set, name: string, text: string) -> Status {
	api := ensure_loaded()
	return api.sources_add(s.handle, to_cstr(name), to_cstr(text))
}

sources_add_bytes :: proc(s: Source_Set, name: string, raw_bytes: []u8) -> Status {
	api := ensure_loaded()
	return api.sources_add(s.handle, to_cstr(name), bytes_to_cstr(raw_bytes))
}

sources_compile :: proc(s: Source_Set, root: string, allocator := context.allocator) -> Compile_Result {
	api := ensure_loaded()
	prog: Raw_Program
	diags: Raw_Diagnostics
	st := api.compile(s.handle, to_cstr(root), &prog, &diags)
	if st == .Ok {
		if diags != nil {
			api.diagnostics_free(diags)
		}
		return Compile_Result{program = Program{handle = prog}, status = .Ok}
	}
	diag_str := ""
	if diags != nil {
		diag_str = from_cstr_clone(api.diagnostics_json(diags), allocator)
		api.diagnostics_free(diags)
	}
	return Compile_Result{diagnostics_json = diag_str, status = st}
}

program_destroy :: proc(p: ^Program) {
	if p != nil && p.handle != nil {
		api := ensure_loaded()
		api.program_free(p.handle)
		p.handle = nil
	}
}

program_load :: proc(image: []u8) -> (program: Program, status: Status) {
	api := ensure_loaded()
	out: Raw_Program
	ptr: [^]u8 = raw_data(image) if len(image) > 0 else nil
	st := api.program_load(ptr, c.size_t(len(image)), &out)
	return Program{handle = out}, st
}

program_encode :: proc(p: Program, allocator := context.allocator) -> (bytes: []u8, status: Status) {
	api := ensure_loaded()
	buf: Raw_Buffer
	st := api.program_encode(p.handle, &buf)
	if st != .Ok {
		return nil, st
	}
	return take_buffer_bytes(buf, allocator), .Ok
}

program_logical_size :: proc(p: Program) -> u64 {
	api := ensure_loaded()
	return api.program_logical_size(p.handle)
}

program_schema_json :: proc(p: Program, allocator := context.allocator) -> (json: string, status: Status) {
	api := ensure_loaded()
	buf: Raw_Buffer
	st := api.program_schema_json(p.handle, &buf)
	if st != .Ok {
		return "", st
	}
	return take_buffer_string(buf, allocator), .Ok
}

program_export_reaches_json :: proc(p: Program, export_name: string, allocator := context.allocator) -> (json: string, status: Status) {
	api := ensure_loaded()
	buf: Raw_Buffer
	st := api.program_reaches_json(p.handle, to_cstr(export_name), &buf)
	if st != .Ok {
		return "", st
	}
	return take_buffer_string(buf, allocator), .Ok
}

Replay_Result :: struct {
	report_json: string,
	error_msg:   string,
	status:      Status,
}

program_replay_json :: proc(p: Program, transcript_json: string, allocator := context.allocator) -> Replay_Result {
	api := ensure_loaded()
	buf: Raw_Buffer
	st := api.replay_json(p.handle, to_cstr(transcript_json), &buf)
	if st != .Ok {
		err_msg := from_cstr_clone(api.last_error(), allocator)
		return Replay_Result{error_msg = err_msg, status = st}
	}
	return Replay_Result{report_json = take_buffer_string(buf, allocator), status = .Ok}
}

// ---------------------------------------------------------------------------
// Linker & Instance (deferred host calls only — no C callbacks)
// ---------------------------------------------------------------------------

// Odin host handler invoked by vm_call when a deferred extern runs.
// Return is_err = true with err_msg to fail the call with a HostError trap.
// Note: reply is converted to C immediately by vm_call, then destroyed if owned
// using reply_allocator (or caller may allocate reply on temp_allocator).
Host_Proc :: #type proc(userdata: rawptr, args: []Value, allocator: mem.Allocator) -> (reply: Value, err_msg: string, is_err: bool)

Host_Binding :: struct {
	fn:       Host_Proc,
	userdata: rawptr,
}

Linker :: struct {
	handle:    Raw_Linker,
	hosts:     map[string]Host_Binding,
	allocator: mem.Allocator,
}

Instance :: struct {
	handle:    Raw_Instance,
	hosts:     map[string]Host_Binding,
	allocator: mem.Allocator,
}

linker_new :: proc(allocator := context.allocator) -> Linker {
	api := ensure_loaded()
	return Linker{
		handle    = api.linker_new(),
		hosts     = make(map[string]Host_Binding, allocator),
		allocator = allocator,
	}
}

linker_destroy :: proc(l: ^Linker) {
	if l == nil {
		return
	}
	if l.handle != nil {
		api := ensure_loaded()
		api.linker_free(l.handle)
		l.handle = nil
	}
	for k in l.hosts {
		delete(k, l.allocator)
	}
	delete(l.hosts)
}

linker_defer :: proc(l: ^Linker, qualified_name: string) -> Status {
	api := ensure_loaded()
	return api.linker_defer(l.handle, to_cstr(qualified_name))
}

linker_bind :: proc(l: ^Linker, qualified_name: string, fn: Host_Proc, userdata: rawptr = nil) -> Status {
	st := linker_defer(l, qualified_name)
	if st != .Ok {
		return st
	}
	l.hosts[strings.clone(qualified_name, l.allocator)] = Host_Binding{fn = fn, userdata = userdata}
	return .Ok
}

linker_instantiate :: proc(l: ^Linker, program: Program, allocator := context.allocator) -> (inst: Instance, status: Status) {
	api := ensure_loaded()
	out: Raw_Instance
	st := api.linker_instantiate(l.handle, program.handle, &out)
	if st != .Ok {
		return {}, st
	}
	copied := make(map[string]Host_Binding, allocator)
	for k, v in l.hosts {
		copied[strings.clone(k, allocator)] = v
	}
	return Instance{
		handle    = out,
		hosts     = copied,
		allocator = allocator,
	}, .Ok
}

instance_destroy :: proc(inst: ^Instance) {
	if inst == nil {
		return
	}
	if inst.handle != nil {
		api := ensure_loaded()
		api.instance_free(inst.handle)
		inst.handle = nil
	}
	for k in inst.hosts {
		delete(k, inst.allocator)
	}
	delete(inst.hosts)
}

// ---------------------------------------------------------------------------
// Virtual Machine
// ---------------------------------------------------------------------------

Vm :: struct {
	handle: Raw_Vm,
}

Step_Done :: struct {
	value: Value,
	stats: Stats,
}

Step_Yielded :: struct {}

Step_Host_Call :: struct {
	name: string,
	args: []Value,
}

Step_Trap :: struct {
	trap: Trap_Info,
}

Step :: union {
	Step_Done,
	Step_Yielded,
	Step_Host_Call,
	Step_Trap,
}

step_destroy :: proc(step: Step, allocator := context.allocator) {
	switch s in step {
	case Step_Done:
		value_destroy(s.value, allocator)
	case Step_Yielded:
		// nothing
	case Step_Host_Call:
		delete(s.name, allocator)
		for a in s.args {
			value_destroy(a, allocator)
		}
		delete(s.args, allocator)
	case Step_Trap:
		trap_info_destroy(s.trap, allocator)
	}
}

Call_Outcome :: struct {
	value:   Value,
	stats:   Stats,
	trap:    Trap_Info,
	trapped: bool,
	status:  Status,
}

call_outcome_destroy :: proc(o: Call_Outcome, allocator := context.allocator) {
	if o.trapped {
		trap_info_destroy(o.trap, allocator)
	} else if o.status == .Ok {
		value_destroy(o.value, allocator)
	}
}

vm_new :: proc() -> Vm {
	api := ensure_loaded()
	return Vm{handle = api.vm_new()}
}

vm_destroy :: proc(vm: ^Vm) {
	if vm != nil && vm.handle != nil {
		api := ensure_loaded()
		api.vm_free(vm.handle)
		vm.handle = nil
	}
}

vm_start :: proc(
	vm: Vm,
	instance: Instance,
	export_name: string,
	args: []Value = nil,
	limits: ^Limits = nil,
	allocator := context.allocator,
) -> (trap: Trap_Info, trapped: bool, status: Status) {
	api := ensure_loaded()
	ptrs, st := convert_all_to_c(args, context.temp_allocator)
	if st != .Ok {
		return {}, false, st
	}
	defer {
		for p in ptrs {
			api.value_free(p)
		}
		delete(ptrs, context.temp_allocator)
	}
	arr: [^]Raw_Value = raw_data(ptrs) if len(ptrs) > 0 else nil
	raw_trap: Raw_Trap
	st = api.vm_start(vm.handle, instance.handle, to_cstr(export_name), arr, c.size_t(len(ptrs)), limits, &raw_trap)
	if st == .Trap && raw_trap != nil {
		return take_trap(raw_trap, allocator), true, .Trap
	}
	return {}, false, st
}

vm_resume :: proc(vm: Vm, slice_fuel: u64 = UNLIMITED_SLICE, allocator := context.allocator) -> (step: Step, status: Status) {
	api := ensure_loaded()
	kind: Step_Kind
	raw_res: Raw_Value
	raw_trap: Raw_Trap
	stats: Stats
	st := api.vm_resume(vm.handle, slice_fuel, &kind, &raw_res, &raw_trap, &stats)
	if st == .Trap && raw_trap != nil {
		return Step_Trap{trap = take_trap(raw_trap, allocator)}, .Ok
	}
	if st != .Ok {
		return nil, st
	}
	switch kind {
	case .Done:
		val, vst := value_take_c(raw_res, allocator)
		if vst != .Ok {
			return nil, vst
		}
		return Step_Done{value = val, stats = stats}, .Ok
	case .Yielded:
		return Step_Yielded{}, .Ok
	case .Host_Call:
		call, pst := vm_pending_call(vm, allocator)
		if pst != .Ok {
			return nil, pst
		}
		return call, .Ok
	}
	return nil, .Internal
}

vm_pending_call :: proc(vm: Vm, allocator := context.allocator) -> (call: Step_Host_Call, status: Status) {
	api := ensure_loaded()
	name_c: CStr
	args_ptr: [^]Raw_Value
	argc: c.size_t
	st := api.vm_pending_call(vm.handle, &name_c, &args_ptr, &argc)
	if st != .Ok {
		return {}, st
	}
	n := int(argc)
	vals: []Value = nil
	if n > 0 {
		vals = make([]Value, n, allocator)
		for i in 0 ..< n {
			v, vst := value_from_c(args_ptr[i], allocator)
			if vst != .Ok {
				for j in 0 ..< i {
					value_destroy(vals[j], allocator)
				}
				delete(vals, allocator)
				return {}, vst
			}
			vals[i] = v
		}
	}
	return Step_Host_Call{name = from_cstr_clone(name_c, allocator), args = vals}, .Ok
}

// Provide a reply to a pending deferred call.
// Returns .Trap when the reply caused a trap; the next vm_resume returns Step_Trap.
vm_provide :: proc(vm: Vm, value: Value, host_fuel: u64 = 0) -> Status {
	api := ensure_loaded()
	raw, st := value_to_c(value)
	if st != .Ok {
		return st
	}
	// morrow_vm_provide consumes raw even on failure.
	return api.vm_provide(vm.handle, raw, host_fuel)
}

vm_provide_error :: proc(vm: Vm, message: string) -> Status {
	api := ensure_loaded()
	return api.vm_provide_error(vm.handle, to_cstr(message))
}

vm_cancel :: proc(vm: Vm) {
	if vm.handle != nil {
		api := ensure_loaded()
		api.vm_cancel(vm.handle)
	}
}

vm_set_recording :: proc(vm: Vm, enabled: bool) -> Status {
	api := ensure_loaded()
	return api.vm_set_recording(vm.handle, enabled)
}

vm_take_transcript_json :: proc(vm: Vm, allocator := context.allocator) -> (json: string, found: bool, status: Status) {
	api := ensure_loaded()
	buf: Raw_Buffer
	st := api.vm_take_transcript_json(vm.handle, &buf)
	if st == .Not_Found {
		return "", false, .Ok
	}
	if st != .Ok {
		return "", false, st
	}
	return take_buffer_string(buf, allocator), true, .Ok
}

// Blocking helper that drives the stepped ABI and dispatches bound Odin host procs.
vm_call :: proc(
	vm: Vm,
	instance: Instance,
	export_name: string,
	args: []Value = nil,
	limits: ^Limits = nil,
	slice_fuel: u64 = UNLIMITED_SLICE,
	allocator := context.allocator,
) -> Call_Outcome {
	trap, trapped, st := vm_start(vm, instance, export_name, args, limits, allocator)
	if trapped {
		return Call_Outcome{trap = trap, trapped = true, status = .Trap}
	}
	if st != .Ok {
		return Call_Outcome{status = st}
	}

	for {
		step, rst := vm_resume(vm, slice_fuel, allocator)
		if rst != .Ok {
			vm_cancel(vm)
			return Call_Outcome{status = rst}
		}
		switch s in step {
		case Step_Done:
			return Call_Outcome{value = s.value, stats = s.stats, status = .Ok}
		case Step_Trap:
			return Call_Outcome{trap = s.trap, trapped = true, status = .Trap}
		case Step_Yielded:
			continue
		case Step_Host_Call:
			defer step_destroy(s, allocator)
			binding, ok := instance.hosts[s.name]
			if !ok || binding.fn == nil {
				msg := strings.concatenate({"no host function bound for ", s.name}, context.temp_allocator)
				defer delete(msg, context.temp_allocator)
				_ = vm_provide_error(vm, msg)
				continue
			}
			reply, err_msg, is_err := binding.fn(binding.userdata, s.args, context.temp_allocator)
			if is_err {
				_ = vm_provide_error(vm, err_msg)
				continue
			}
			defer value_destroy(reply, context.temp_allocator)
			pst := vm_provide(vm, reply, 0)
			if pst != .Ok && pst != .Trap {
				vm_cancel(vm)
				return Call_Outcome{status = pst}
			}
		}
	}
}

instance_call :: proc(
	instance: Instance,
	export_name: string,
	args: []Value = nil,
	limits: ^Limits = nil,
	slice_fuel: u64 = UNLIMITED_SLICE,
	allocator := context.allocator,
) -> Call_Outcome {
	vm := vm_new()
	defer vm_destroy(&vm)
	return vm_call(vm, instance, export_name, args, limits, slice_fuel, allocator)
}
