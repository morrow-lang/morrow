package morrow

import "core:c"
import "core:dynlib"
import "core:os"
import "core:path/filepath"
import "core:strings"
import "core:sync"

ABI_VERSION :: u32(1)
UNLIMITED_SLICE :: max(u64)

Status :: enum c.int {
	Ok           = 0,
	Invalid_Arg  = 1,
	Compile      = 2,
	Link         = 3,
	Trap         = 4,
	Type         = 5,
	Not_Found    = 6,
	Reentrant    = 7,
	Bad_Bytecode = 8,
	Utf8         = 9,
	Non_Finite   = 10,
	Bad_State    = 11,
	Checkpoint   = 12,
	Internal     = 255,
}

Trap_Kind :: enum c.int {
	None                = 0,
	Out_Of_Fuel         = 1,
	Out_Of_Memory       = 2,
	Call_Depth_Exceeded = 3,
	Integer_Overflow    = 4,
	Division_By_Zero    = 5,
	Float_Not_Finite    = 6,
	Index_Out_Of_Bounds = 7,
	Key_Not_Found       = 8,
	Host_Error          = 9,
	Host_Type_Mismatch  = 10,
	Bad_Bytecode        = 11,
	Assertion_Failed    = 12,
}

Step_Kind :: enum c.int {
	Done      = 0,
	Yielded   = 1,
	Host_Call = 2,
}

Value_Kind :: enum c.int {
	Unit    = 0,
	Bool    = 1,
	Int     = 2,
	Float   = 3,
	String  = 4,
	List    = 5,
	Map     = 6,
	Record  = 7,
	Variant = 8,
}

CStr :: struct {
	ptr: [^]u8,
	len: c.size_t,
}

CBytes :: struct {
	ptr: [^]u8,
	len: c.size_t,
}

Limits :: struct {
	fuel:         u64,
	memory_bytes: u64,
	call_depth:   u32,
}

DEFAULT_LIMITS :: Limits{
	fuel         = 100_000,
	memory_bytes = 1024 * 1024,
	call_depth   = 64,
}

Stats :: struct {
	fuel_used: u64,
	mem_peak:  u64,
}

Raw_Sources     :: distinct rawptr
Raw_Program     :: distinct rawptr
Raw_Diagnostics :: distinct rawptr
Raw_Linker      :: distinct rawptr
Raw_Instance    :: distinct rawptr
Raw_Vm          :: distinct rawptr
Raw_Value       :: distinct rawptr
Raw_Trap        :: distinct rawptr
Raw_Buffer      :: distinct rawptr

// Dynamic symbol table loaded from libmorrow_ffi via core:dynlib.
// Every field maps to `morrow_<field_name>` with C99 calling convention.
Native_API :: struct {
	__handle:               dynlib.Library,

	abi_version:            proc "c" () -> u32,
	buffer_bytes:           proc "c" (buf: Raw_Buffer) -> CBytes,
	buffer_free:            proc "c" (buf: Raw_Buffer),

	sources_new:            proc "c" () -> Raw_Sources,
	sources_add:            proc "c" (sources: Raw_Sources, name: CStr, text: CStr) -> Status,
	sources_free:           proc "c" (sources: Raw_Sources),
	compile:                proc "c" (sources: Raw_Sources, root: CStr, out_program: ^Raw_Program, out_diags: ^Raw_Diagnostics) -> Status,

	program_load:           proc "c" (bytes: [^]u8, len: c.size_t, out_program: ^Raw_Program) -> Status,
	program_encode:         proc "c" (program: Raw_Program, out_buf: ^Raw_Buffer) -> Status,
	program_logical_size:   proc "c" (program: Raw_Program) -> u64,
	program_schema_json:    proc "c" (program: Raw_Program, out_buf: ^Raw_Buffer) -> Status,
	program_reaches_json:   proc "c" (program: Raw_Program, export_name: CStr, out_buf: ^Raw_Buffer) -> Status,
	replay_json:            proc "c" (program: Raw_Program, transcript_json: CStr, out_report_json: ^Raw_Buffer) -> Status,
	last_error:             proc "c" () -> CStr,
	program_free:           proc "c" (program: Raw_Program),

	diagnostics_count:      proc "c" (diags: Raw_Diagnostics) -> c.size_t,
	diagnostics_json:       proc "c" (diags: Raw_Diagnostics) -> CStr,
	diagnostics_free:       proc "c" (diags: Raw_Diagnostics),

	linker_new:             proc "c" () -> Raw_Linker,
	linker_defer:           proc "c" (linker: Raw_Linker, qualified_name: CStr) -> Status,
	linker_instantiate:     proc "c" (linker: Raw_Linker, program: Raw_Program, out_instance: ^Raw_Instance) -> Status,
	linker_free:            proc "c" (linker: Raw_Linker),
	instance_free:          proc "c" (instance: Raw_Instance),

	vm_new:                 proc "c" () -> Raw_Vm,
	vm_set_recording:       proc "c" (vm: Raw_Vm, enabled: bool) -> Status,
	vm_take_transcript_json: proc "c" (vm: Raw_Vm, out_json: ^Raw_Buffer) -> Status,
	vm_start:               proc "c" (vm: Raw_Vm, instance: Raw_Instance, export_name: CStr, args: [^]Raw_Value, argc: c.size_t, limits: ^Limits, out_trap: ^Raw_Trap) -> Status,
	vm_resume:              proc "c" (vm: Raw_Vm, slice_fuel: u64, out_kind: ^Step_Kind, out_result: ^Raw_Value, out_trap: ^Raw_Trap, out_stats: ^Stats) -> Status,
	vm_pending_call:        proc "c" (vm: Raw_Vm, out_name: ^CStr, out_args: ^[^]Raw_Value, out_argc: ^c.size_t) -> Status,
	vm_provide:             proc "c" (vm: Raw_Vm, reply: Raw_Value, host_fuel: u64) -> Status,
	vm_provide_error:       proc "c" (vm: Raw_Vm, message: CStr) -> Status,
	vm_cancel:              proc "c" (vm: Raw_Vm),
	vm_free:                proc "c" (vm: Raw_Vm),

	trap_kind_get:          proc "c" (trap: Raw_Trap) -> Trap_Kind,
	trap_message:           proc "c" (trap: Raw_Trap) -> CStr,
	trap_json:              proc "c" (trap: Raw_Trap) -> CStr,
	trap_stats:             proc "c" (trap: Raw_Trap) -> Stats,
	trap_free:              proc "c" (trap: Raw_Trap),

	value_unit:             proc "c" () -> Raw_Value,
	value_bool:             proc "c" (v: bool) -> Raw_Value,
	value_int:              proc "c" (v: i64) -> Raw_Value,
	value_float:            proc "c" (v: f64, out_val: ^Raw_Value) -> Status,
	value_string:           proc "c" (s: CStr, out_val: ^Raw_Value) -> Status,
	value_list_new:         proc "c" () -> Raw_Value,
	value_list_push:        proc "c" (list: Raw_Value, elem: Raw_Value) -> Status,
	value_map_new:          proc "c" () -> Raw_Value,
	value_map_insert_int:   proc "c" (m: Raw_Value, key: i64, val: Raw_Value) -> Status,
	value_map_insert_str:   proc "c" (m: Raw_Value, key: CStr, val: Raw_Value) -> Status,
	value_record_new:       proc "c" (type_name: CStr, fields: [^]Raw_Value, field_count: c.size_t, out_val: ^Raw_Value) -> Status,
	value_variant_new:      proc "c" (type_name: CStr, variant_name: CStr, fields: [^]Raw_Value, field_count: c.size_t, out_val: ^Raw_Value) -> Status,

	value_kind_get:         proc "c" (val: Raw_Value) -> Value_Kind,
	value_as_bool:          proc "c" (val: Raw_Value, out: ^bool) -> Status,
	value_as_int:           proc "c" (val: Raw_Value, out: ^i64) -> Status,
	value_as_float:         proc "c" (val: Raw_Value, out: ^f64) -> Status,
	value_as_str:           proc "c" (val: Raw_Value, out: ^CStr) -> Status,
	value_len:              proc "c" (val: Raw_Value) -> c.size_t,
	value_list_get:         proc "c" (val: Raw_Value, index: c.size_t) -> Raw_Value,
	value_field_get:        proc "c" (val: Raw_Value, index: c.size_t) -> Raw_Value,
	value_map_entry:        proc "c" (val: Raw_Value, index: c.size_t, out_key_kind: ^Value_Kind, out_int_key: ^i64, out_str_key: ^CStr, out_value: ^Raw_Value) -> Status,
	value_type_name:        proc "c" (val: Raw_Value, out: ^CStr) -> Status,
	value_variant_name:     proc "c" (val: Raw_Value, out: ^CStr) -> Status,
	value_format_canonical: proc "c" (val: Raw_Value, out_buf: ^Raw_Buffer) -> Status,
	value_free:             proc "c" (val: Raw_Value),
}

// Optional compile-time foreign link mode (`-define:MORROW_STATIC=true`).
MORROW_STATIC :: #config(MORROW_STATIC, false)

when MORROW_STATIC {
	when ODIN_OS == .Darwin {
		foreign import morrow_c "../target/debug/libmorrow_ffi.a"
	} else when ODIN_OS == .Windows {
		foreign import morrow_c "../target/debug/morrow_ffi.lib"
	} else {
		foreign import morrow_c "../target/debug/libmorrow_ffi.a"
	}

	@(default_calling_convention = "c", link_prefix = "morrow_")
	foreign morrow_c {
		abi_version :: proc() -> u32 ---
	}
}

@(private)
g_api: Native_API
@(private)
g_loaded: bool
@(private)
g_load_mutex: sync.Mutex

@(private)
default_library_name :: proc() -> string {
	when ODIN_OS == .Darwin {
		return "libmorrow_ffi.dylib"
	} else when ODIN_OS == .Windows {
		return "morrow_ffi.dll"
	} else {
		return "libmorrow_ffi.so"
	}
}

// Load libmorrow_ffi honoring MORROW_LIB, then target/debug fallback, then system loader path.
load_library :: proc() -> bool {
	if sync.atomic_load(&g_loaded) {
		return true
	}
	sync.mutex_lock(&g_load_mutex)
	defer sync.mutex_unlock(&g_load_mutex)
	if sync.atomic_load(&g_loaded) {
		return true
	}

	lib_name := default_library_name()
	if env_path, found := os.lookup_env("MORROW_LIB", context.temp_allocator); found && len(env_path) > 0 {
		return try_load_from(env_path)
	}

	// Candidate 1: repo root relative to this source file (odin/ -> ../target/debug/<lib>)
	repo_root := filepath.dir(strings.trim_right(#directory, "/\\"))
	cand1, _ := filepath.join({repo_root, "target", "debug", lib_name}, context.temp_allocator)
	if os.is_file(cand1) && try_load_from(cand1) {
		return true
	}

	// Candidate 2: current working directory target/debug/<lib>
	cand2, _ := filepath.join({"target", "debug", lib_name}, context.temp_allocator)
	if os.is_file(cand2) && try_load_from(cand2) {
		return true
	}

	// Candidate 3: system loader search path
	return try_load_from(lib_name)
}

@(private)
try_load_from :: proc(path: string) -> bool {
	_, ok := dynlib.initialize_symbols(&g_api, path, "morrow_")
	if !ok {
		return false
	}
	if g_api.abi_version == nil || g_api.abi_version() != ABI_VERSION {
		if g_api.__handle != nil {
			dynlib.unload_library(g_api.__handle)
		}
		g_api = {}
		return false
	}
	sync.atomic_store(&g_loaded, true)
	return true
}

@(private)
ensure_loaded :: proc() -> ^Native_API {
	if !sync.atomic_load(&g_loaded) {
		ok := load_library()
		assert(ok, "could not load libmorrow_ffi; build with `cargo build -p morrow-ffi` or set MORROW_LIB")
	}
	return &g_api
}

@(private)
to_cstr :: proc(s: string) -> CStr {
	if len(s) == 0 {
		return CStr{ptr = nil, len = 0}
	}
	return CStr{ptr = raw_data(s), len = c.size_t(len(s))}
}

@(private)
bytes_to_cstr :: proc(b: []u8) -> CStr {
	if len(b) == 0 {
		return CStr{ptr = nil, len = 0}
	}
	return CStr{ptr = raw_data(b), len = c.size_t(len(b))}
}

@(private)
from_cstr_clone :: proc(s: CStr, allocator := context.allocator) -> string {
	if s.ptr == nil || s.len == 0 {
		return strings.clone("", allocator)
	}
	view := string(s.ptr[:int(s.len)])
	return strings.clone(view, allocator)
}

@(private)
take_buffer_bytes :: proc(buf: Raw_Buffer, allocator := context.allocator) -> []u8 {
	api := ensure_loaded()
	if buf == nil {
		return nil
	}
	defer api.buffer_free(buf)
	view := api.buffer_bytes(buf)
	if view.ptr == nil || view.len == 0 {
		return nil
	}
	out := make([]u8, int(view.len), allocator)
	copy(out, view.ptr[:int(view.len)])
	return out
}

@(private)
take_buffer_string :: proc(buf: Raw_Buffer, allocator := context.allocator) -> string {
	bytes := take_buffer_bytes(buf, allocator)
	return string(bytes)
}

abi_version :: proc() -> u32 {
	api := ensure_loaded()
	return api.abi_version()
}
