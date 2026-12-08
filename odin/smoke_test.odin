package morrow

import "core:math"
import "core:mem"
import "core:strings"
import "core:testing"

@(private)
HOST_IFACE :: `pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
pub extern fn fail(msg: String) -> Int
`

@(private)
PLUGIN :: `import host

pub fn sum(a: String, b: String) -> Int {
    host.log(a)
    host.lookup(a) + host.lookup(b)
}

pub fn explode(msg: String) -> Int {
    host.fail(msg)
}

pub fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}

pub fn grow(n: Int) -> List<Int> {
    let mut xs: List<Int> = []
    for i in 0..n {
        xs.push(i)
    }
    xs
}
`

@(private)
VALUES_SRC :: `pub record Point {
    x: Int,
    y: Float,
}

pub enum Shape {
    Circle(Float),
    Dot,
}

pub record All {
    unit: Unit,
    flag: Bool,
    count: Int,
    ratio: Float,
    name: String,
    tags: List<String>,
    ids: Map<Int, String>,
    names: Map<String, Int>,
    origin: Point,
    shape: Shape,
    maybe: Option<Int>,
    nothing: Option<Unit>,
    outcome: Result<Int, String>,
}

pub fn echo(a: All) -> All { a }
pub fn echo_unit(u: Unit) -> Unit { u }
pub fn echo_opt(o: Option<Unit>) -> Option<Unit> { o }
pub fn echo_int(n: Int) -> Int { n }
pub fn echo_bool(b: Bool) -> Bool { b }
`

@(private)
compile_plugin :: proc(t: ^testing.T) -> Program {
	s := sources_new()
	defer sources_destroy(&s)
	testing.expect_value(t, sources_add(s, "host", HOST_IFACE), Status.Ok)
	testing.expect_value(t, sources_add(s, "plugin", PLUGIN), Status.Ok)
	res := sources_compile(s, "plugin")
	testing.expect_value(t, res.status, Status.Ok)
	return res.program
}

@(test)
test_abi_version :: proc(t: ^testing.T) {
	testing.expect_value(t, abi_version(), ABI_VERSION)
	testing.expect_value(t, abi_version(), u32(1))
}

@(test)
test_compile_diagnostics_and_utf8 :: proc(t: ^testing.T) {
	s := sources_new()
	defer sources_destroy(&s)
	testing.expect_value(t, sources_add(s, "main", "pub fn main() -> Int {\n    false\n}\n"), Status.Ok)

	bad_bytes := [1]u8{0xff}
	testing.expect_value(t, sources_add_bytes(s, "bad", bad_bytes[:]), Status.Utf8)

	res := sources_compile(s, "main")
	defer delete(res.diagnostics_json)
	testing.expect_value(t, res.status, Status.Compile)
	testing.expect(t, strings.contains(res.diagnostics_json, `"ok":false`), "expected ok:false in diagnostics")
	testing.expect(t, strings.contains(res.diagnostics_json, `"line":2`), "expected line:2 in diagnostics")
}

@(test)
test_bytecode_roundtrip :: proc(t: ^testing.T) {
	s := sources_new()
	defer sources_destroy(&s)
	testing.expect_value(t, sources_add(s, "main", "pub fn main() -> Int {\n    6 * 7\n}\n"), Status.Ok)
	cr := sources_compile(s, "main")
	testing.expect_value(t, cr.status, Status.Ok)
	prog := cr.program

	image, enc_st := program_encode(prog)
	defer delete(image)
	testing.expect_value(t, enc_st, Status.Ok)
	program_destroy(&prog)

	_, bad_st := program_load(image[:len(image) / 2])
	testing.expect_value(t, bad_st, Status.Bad_Bytecode)

	reloaded, load_st := program_load(image)
	defer program_destroy(&reloaded)
	testing.expect_value(t, load_st, Status.Ok)
	testing.expect(t, program_logical_size(reloaded) > 0, "expected non-zero logical size")

	reencoded, re_st := program_encode(reloaded)
	defer delete(reencoded)
	testing.expect_value(t, re_st, Status.Ok)
	testing.expect_value(t, len(reencoded), len(image))

	linker := linker_new()
	defer linker_destroy(&linker)
	inst, ist := linker_instantiate(&linker, reloaded)
	defer instance_destroy(&inst)
	testing.expect_value(t, ist, Status.Ok)

	out := instance_call(inst, "main")
	defer call_outcome_destroy(out)
	testing.expect_value(t, out.status, Status.Ok)
	testing.expect_value(t, out.value.(i64), i64(42))

	missing := instance_call(inst, "missing")
	defer call_outcome_destroy(missing)
	testing.expect_value(t, missing.status, Status.Not_Found)
}

@(test)
test_schema_and_reachability :: proc(t: ^testing.T) {
	prog := compile_plugin(t)
	defer program_destroy(&prog)

	reaches_sum, st1 := program_export_reaches_json(prog, "sum")
	defer delete(reaches_sum)
	testing.expect_value(t, st1, Status.Ok)
	testing.expect_value(t, reaches_sum, `["host.log","host.lookup"]`)

	reaches_spin, st2 := program_export_reaches_json(prog, "spin")
	defer delete(reaches_spin)
	testing.expect_value(t, st2, Status.Ok)
	testing.expect_value(t, reaches_spin, `[]`)

	_, st3 := program_export_reaches_json(prog, "missing")
	testing.expect_value(t, st3, Status.Not_Found)

	schema, st4 := program_schema_json(prog)
	defer delete(schema)
	testing.expect_value(t, st4, Status.Ok)
	testing.expect(t, strings.contains(schema, `"schema_version":1`), "expected schema_version:1")
	testing.expect(t, strings.contains(schema, `{"name":"host.lookup","params":["String"],"returns":"Int"}`), "expected host.lookup in schema")
}

@(test)
test_value_roundtrip_and_distinctions :: proc(t: ^testing.T) {
	s := sources_new()
	defer sources_destroy(&s)
	testing.expect_value(t, sources_add(s, "main", VALUES_SRC), Status.Ok)
	cr := sources_compile(s, "main")
	testing.expect_value(t, cr.status, Status.Ok)
	prog := cr.program
	defer program_destroy(&prog)

	linker := linker_new()
	defer linker_destroy(&linker)
	inst, ist := linker_instantiate(&linker, prog)
	defer instance_destroy(&inst)
	testing.expect_value(t, ist, Status.Ok)

	tags := [2]Value{"a", "b"}
	int_entries := [2]Int_Map_Entry{{key = 7, value = "seven"}, {key = 1, value = "one"}}
	str_entries := [1]Str_Map_Entry{{key = "x", value = i64(1)}}
	pt_fields := [2]Value{i64(1), f64(0.5)}
	circle_fields := [1]Value{f64(1.5)}
	some_fields := [1]Value{i64(3)}
	err_fields := [1]Value{"nope"}

	all_fields := [13]Value{
		Unit{},
		true,
		i64(-9),
		f64(2.5),
		"odin ✓",
		tags[:],
		Int_Map{entries = int_entries[:]},
		Str_Map{entries = str_entries[:]},
		Record{type_name = "Point", fields = pt_fields[:]},
		Variant{type_name = "Shape", variant_name = "Circle", fields = circle_fields[:]},
		Variant{type_name = "Option", variant_name = "Some", fields = some_fields[:]},
		Variant{type_name = "Option", variant_name = "None", fields = nil},
		Variant{type_name = "Result", variant_name = "Err", fields = err_fields[:]},
	}
	all_val := Value(Record{type_name = "All", fields = all_fields[:]})
	expected := `All((), true, -9, 2.5, "odin ✓", ["a", "b"], [1: "one", 7: "seven"], ["x": 1], Point(1, 0.5), Shape::Circle(1.5), Some(3), None, Err("nope"))`

	c_in, cst := canonical(all_val)
	defer delete(c_in)
	testing.expect_value(t, cst, Status.Ok)
	testing.expect_value(t, c_in, expected)

	call_args := [1]Value{all_val}
	out := instance_call(inst, "echo", call_args[:])
	defer call_outcome_destroy(out)
	testing.expect_value(t, out.status, Status.Ok)

	c_out, cst2 := canonical(out.value)
	defer delete(c_out)
	testing.expect_value(t, cst2, Status.Ok)
	testing.expect_value(t, c_out, expected)

	rec := out.value.(Record)
	testing.expect_value(t, rec.type_name, "All")
	_, is_unit := rec.fields[0].(Unit)
	testing.expect(t, is_unit, "field 0 should be Unit")
	testing.expect_value(t, rec.fields[1].(bool), true)
	testing.expect_value(t, rec.fields[2].(i64), i64(-9))
	testing.expect_value(t, rec.fields[3].(f64), f64(2.5))
	testing.expect_value(t, rec.fields[4].(string), "odin ✓")

	// i64 bounds
	max_arg := [1]Value{max(i64)}
	max_out := instance_call(inst, "echo_int", max_arg[:])
	defer call_outcome_destroy(max_out)
	testing.expect_value(t, max_out.status, Status.Ok)
	testing.expect_value(t, max_out.value.(i64), max(i64))

	min_arg := [1]Value{min(i64)}
	min_out := instance_call(inst, "echo_int", min_arg[:])
	defer call_outcome_destroy(min_out)
	testing.expect_value(t, min_out.status, Status.Ok)
	testing.expect_value(t, min_out.value.(i64), min(i64))

	// Bool vs Int distinction
	bool_arg := [1]Value{true}
	bool_out := instance_call(inst, "echo_bool", bool_arg[:])
	defer call_outcome_destroy(bool_out)
	testing.expect_value(t, bool_out.status, Status.Ok)
	testing.expect_value(t, bool_out.value.(bool), true)

	bi_trap := instance_call(inst, "echo_int", bool_arg[:])
	defer call_outcome_destroy(bi_trap)
	testing.expect(t, bi_trap.trapped, "expected trap passing Bool to Int")
	testing.expect_value(t, bi_trap.trap.kind, Trap_Kind.Host_Type_Mismatch)

	// Unit vs Option::None distinction
	unit_arg := [1]Value{Unit{}}
	unit_out := instance_call(inst, "echo_unit", unit_arg[:])
	defer call_outcome_destroy(unit_out)
	testing.expect_value(t, unit_out.status, Status.Ok)
	_, ok_u := unit_out.value.(Unit)
	testing.expect(t, ok_u, "expected Unit")

	none_val := option_none()
	defer value_destroy(none_val)
	none_arg := [1]Value{none_val}
	opt_out := instance_call(inst, "echo_opt", none_arg[:])
	defer call_outcome_destroy(opt_out)
	testing.expect_value(t, opt_out.status, Status.Ok)
	opt_var, is_var := opt_out.value.(Variant)
	testing.expect(t, is_var, "expected Variant for Option::None")
	testing.expect_value(t, opt_var.variant_name, "None")

	un_trap := instance_call(inst, "echo_opt", unit_arg[:])
	defer call_outcome_destroy(un_trap)
	testing.expect(t, un_trap.trapped, "expected trap passing Unit to Option<Unit>")
	testing.expect_value(t, un_trap.trap.kind, Trap_Kind.Host_Type_Mismatch)

	// Non-finite float rejected
	_, inf_st := canonical(math.inf_f64(1))
	testing.expect_value(t, inf_st, Status.Non_Finite)
	_, nan_st := canonical(math.nan_f64())
	testing.expect_value(t, nan_st, Status.Non_Finite)
}

@(private)
Host_State :: struct {
	lookups: int,
	logs:    int,
}

@(private)
host_lookup :: proc(userdata: rawptr, args: []Value, allocator: mem.Allocator) -> (Value, string, bool) {
	state := (^Host_State)(userdata)
	state.lookups += 1
	key := args[0].(string)
	if key == "a" {
		return i64(10), "", false
	}
	return i64(32), "", false
}

@(private)
host_log :: proc(userdata: rawptr, args: []Value, allocator: mem.Allocator) -> (Value, string, bool) {
	state := (^Host_State)(userdata)
	state.logs += 1
	return Unit{}, "", false
}

@(private)
host_fail :: proc(userdata: rawptr, args: []Value, allocator: mem.Allocator) -> (Value, string, bool) {
	msg := args[0].(string)
	return Unit{}, msg, true
}

@(test)
test_linker_bind_and_host_errors :: proc(t: ^testing.T) {
	prog := compile_plugin(t)
	defer program_destroy(&prog)

	empty := linker_new()
	defer linker_destroy(&empty)
	_, link_st := linker_instantiate(&empty, prog)
	testing.expect_value(t, link_st, Status.Link)

	state := Host_State{}
	linker := linker_new()
	defer linker_destroy(&linker)
	testing.expect_value(t, linker_bind(&linker, "host.lookup", host_lookup, &state), Status.Ok)
	testing.expect_value(t, linker_bind(&linker, "host.log", host_log, &state), Status.Ok)
	testing.expect_value(t, linker_bind(&linker, "host.fail", host_fail, &state), Status.Ok)
	testing.expect_value(t, linker_defer(&linker, "host.fail"), Status.Link)

	inst, ist := linker_instantiate(&linker, prog)
	defer instance_destroy(&inst)
	testing.expect_value(t, ist, Status.Ok)

	vm := vm_new()
	defer vm_destroy(&vm)

	sum_args := [2]Value{"a", "b"}
	res := vm_call(vm, inst, "sum", sum_args[:])
	defer call_outcome_destroy(res)
	testing.expect_value(t, res.status, Status.Ok)
	testing.expect_value(t, res.value.(i64), i64(42))
	testing.expect_value(t, state.lookups, 2)
	testing.expect_value(t, state.logs, 1)
	testing.expect(t, res.stats.fuel_used > 0, "expected fuel_used > 0")

	fail_args := [1]Value{"disk on fire"}
	trap_out := vm_call(vm, inst, "explode", fail_args[:])
	defer call_outcome_destroy(trap_out)
	testing.expect(t, trap_out.trapped, "expected HostError trap")
	testing.expect_value(t, trap_out.trap.kind, Trap_Kind.Host_Error)
	testing.expect_value(t, trap_out.trap.message, "disk on fire")
	testing.expect(t, strings.contains(trap_out.trap.json, `"trap":"HostError"`), "expected HostError in trap JSON")

	// VM reusable after trap
	res2 := vm_call(vm, inst, "sum", sum_args[:])
	defer call_outcome_destroy(res2)
	testing.expect_value(t, res2.status, Status.Ok)
	testing.expect_value(t, res2.value.(i64), i64(42))
}

@(test)
test_raw_stepped_api :: proc(t: ^testing.T) {
	prog := compile_plugin(t)
	defer program_destroy(&prog)

	linker := linker_new()
	defer linker_destroy(&linker)
	testing.expect_value(t, linker_defer(&linker, "host.lookup"), Status.Ok)
	testing.expect_value(t, linker_defer(&linker, "host.log"), Status.Ok)
	testing.expect_value(t, linker_defer(&linker, "host.fail"), Status.Ok)

	inst, ist := linker_instantiate(&linker, prog)
	defer instance_destroy(&inst)
	testing.expect_value(t, ist, Status.Ok)

	vm := vm_new()
	defer vm_destroy(&vm)

	// Fuel slicing matches blocking call
	limits := DEFAULT_LIMITS
	spin_args := [1]Value{i64(250)}
	blocking := vm_call(vm, inst, "spin", spin_args[:], &limits)
	defer call_outcome_destroy(blocking)
	testing.expect_value(t, blocking.status, Status.Ok)

	_, trapped, sst := vm_start(vm, inst, "spin", spin_args[:], &limits)
	testing.expect(t, !trapped && sst == .Ok, "expected start ok")
	_, _, reent := vm_start(vm, inst, "spin", spin_args[:])
	testing.expect_value(t, reent, Status.Reentrant)

	slices := 0
	for {
		slices += 1
		step, rst := vm_resume(vm, 40)
		testing.expect_value(t, rst, Status.Ok)
		if done, is_done := step.(Step_Done); is_done {
			testing.expect_value(t, done.value.(i64), i64(250))
			testing.expect_value(t, done.stats.fuel_used, blocking.stats.fuel_used)
			testing.expect_value(t, done.stats.mem_peak, blocking.stats.mem_peak)
			step_destroy(step)
			break
		}
		_, is_yield := step.(Step_Yielded)
		testing.expect(t, is_yield, "expected Step_Yielded")
	}
	testing.expect(t, slices > 5, "expected multiple slices")

	// Raw deferred host calls
	sum_args := [2]Value{"a", "b"}
	_, trapped, sst = vm_start(vm, inst, "sum", sum_args[:])
	testing.expect(t, !trapped && sst == .Ok, "expected start sum ok")
	calls := 0
	sum_loop: for {
		step, rst := vm_resume(vm, 1000)
		testing.expect_value(t, rst, Status.Ok)
		defer step_destroy(step)
		switch s in step {
		case Step_Done:
			testing.expect_value(t, s.value.(i64), i64(42))
			break sum_loop
		case Step_Yielded:
			continue
		case Step_Host_Call:
			calls += 1
			if s.name == "host.log" {
				testing.expect_value(t, vm_provide(vm, Unit{}), Status.Ok)
			} else {
				key := s.args[0].(string)
				reply := i64(10) if key == "a" else i64(32)
				testing.expect_value(t, vm_provide(vm, reply), Status.Ok)
			}
		case Step_Trap:
			testing.fail_now(t, "unexpected trap during sum")
		}
	}
	testing.expect_value(t, calls, 3)

	// provide_error
	_, _, sst = vm_start(vm, inst, "sum", sum_args[:])
	testing.expect_value(t, sst, Status.Ok)
	s1, r1 := vm_resume(vm)
	testing.expect_value(t, r1, Status.Ok)
	_, is_hc := s1.(Step_Host_Call)
	testing.expect(t, is_hc, "expected Step_Host_Call")
	step_destroy(s1)
	testing.expect_value(t, vm_provide_error(vm, "log is full"), Status.Trap)
	s2, r2 := vm_resume(vm, 1)
	testing.expect_value(t, r2, Status.Ok)
	defer step_destroy(s2)
	st_trap := s2.(Step_Trap)
	testing.expect_value(t, st_trap.trap.kind, Trap_Kind.Host_Error)
	testing.expect_value(t, st_trap.trap.message, "log is full")

	// Host_Type_Mismatch
	_, _, sst = vm_start(vm, inst, "sum", sum_args[:])
	testing.expect_value(t, sst, Status.Ok)
	s3, _ := vm_resume(vm)
	step_destroy(s3)
	testing.expect_value(t, vm_provide(vm, true), Status.Trap)
	s4, _ := vm_resume(vm, 1)
	defer step_destroy(s4)
	testing.expect_value(t, s4.(Step_Trap).trap.kind, Trap_Kind.Host_Type_Mismatch)

	// cancel mid-run
	_, _, sst = vm_start(vm, inst, "spin", spin_args[:])
	testing.expect_value(t, sst, Status.Ok)
	s5, _ := vm_resume(vm, 5)
	_, is_y := s5.(Step_Yielded)
	testing.expect(t, is_y, "expected Step_Yielded")
	vm_cancel(vm)
	_, after_cancel := vm_resume(vm, 5)
	testing.expect_value(t, after_cancel, Status.Invalid_Arg)
}

@(test)
test_resource_limits :: proc(t: ^testing.T) {
	prog := compile_plugin(t)
	defer program_destroy(&prog)

	linker := linker_new()
	defer linker_destroy(&linker)
	testing.expect_value(t, linker_defer(&linker, "host.lookup"), Status.Ok)
	testing.expect_value(t, linker_defer(&linker, "host.log"), Status.Ok)
	testing.expect_value(t, linker_defer(&linker, "host.fail"), Status.Ok)

	inst, ist := linker_instantiate(&linker, prog)
	defer instance_destroy(&inst)
	testing.expect_value(t, ist, Status.Ok)

	vm := vm_new()
	defer vm_destroy(&vm)

	n_arg := [1]Value{i64(300)}
	def_lim := DEFAULT_LIMITS
	ok := vm_call(vm, inst, "spin", n_arg[:], &def_lim)
	fuel_used := ok.stats.fuel_used
	call_outcome_destroy(ok)

	tight_fuel := DEFAULT_LIMITS
	tight_fuel.fuel = fuel_used - 1
	fuel_trap := vm_call(vm, inst, "spin", n_arg[:], &tight_fuel)
	defer call_outcome_destroy(fuel_trap)
	testing.expect(t, fuel_trap.trapped, "expected OutOfFuel trap")
	testing.expect_value(t, fuel_trap.trap.kind, Trap_Kind.Out_Of_Fuel)
	testing.expect_value(t, fuel_trap.trap.stats.fuel_used, fuel_used - 1)
	testing.expect(t, strings.contains(fuel_trap.trap.json, `"trap":"OutOfFuel"`), "expected OutOfFuel JSON")

	grown := vm_call(vm, inst, "grow", n_arg[:], &def_lim)
	mem_peak := grown.stats.mem_peak
	testing.expect_value(t, len(grown.value.([]Value)), 300)
	call_outcome_destroy(grown)

	tight_mem := DEFAULT_LIMITS
	tight_mem.memory_bytes = mem_peak - 1
	mem_trap := vm_call(vm, inst, "grow", n_arg[:], &tight_mem)
	defer call_outcome_destroy(mem_trap)
	testing.expect(t, mem_trap.trapped, "expected OutOfMemory trap")
	testing.expect_value(t, mem_trap.trap.kind, Trap_Kind.Out_Of_Memory)
}

@(test)
test_flight_recorder_and_replay :: proc(t: ^testing.T) {
	prog := compile_plugin(t)
	defer program_destroy(&prog)

	state := Host_State{}
	linker := linker_new()
	defer linker_destroy(&linker)
	testing.expect_value(t, linker_bind(&linker, "host.log", host_log, &state), Status.Ok)
	testing.expect_value(t, linker_bind(&linker, "host.lookup", host_lookup, &state), Status.Ok)
	testing.expect_value(t, linker_defer(&linker, "host.fail"), Status.Ok)

	inst, ist := linker_instantiate(&linker, prog)
	defer instance_destroy(&inst)
	testing.expect_value(t, ist, Status.Ok)

	vm := vm_new()
	defer vm_destroy(&vm)

	_, found0, st0 := vm_take_transcript_json(vm)
	testing.expect_value(t, st0, Status.Ok)
	testing.expect(t, !found0, "expected no transcript initially")

	testing.expect_value(t, vm_set_recording(vm, true), Status.Ok)
	sum_args := [2]Value{"a", "b"}
	res := vm_call(vm, inst, "sum", sum_args[:])
	defer call_outcome_destroy(res)
	testing.expect_value(t, res.status, Status.Ok)
	testing.expect_value(t, res.value.(i64), i64(42))

	transcript, found1, st1 := vm_take_transcript_json(vm)
	defer delete(transcript)
	testing.expect_value(t, st1, Status.Ok)
	testing.expect(t, found1, "expected recorded transcript")
	testing.expect(t, strings.contains(transcript, `"export":"sum"`), "expected export:sum in transcript")

	_, found2, st2 := vm_take_transcript_json(vm)
	testing.expect_value(t, st2, Status.Ok)
	testing.expect(t, !found2, "expected empty transcript after take")

	rep := program_replay_json(prog, transcript)
	defer delete(rep.report_json)
	testing.expect_value(t, rep.status, Status.Ok)
	testing.expect(t, strings.contains(rep.report_json, `"ok":true`), "expected ok:true in replay report")

	bad := program_replay_json(prog, "{bad json")
	defer delete(bad.error_msg)
	testing.expect_value(t, bad.status, Status.Invalid_Arg)
	testing.expect(t, len(bad.error_msg) > 0, "expected non-empty replay error message")
}
