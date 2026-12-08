using Test

include(joinpath(@__DIR__, "..", "src", "Morrow.jl"))
using .Morrow

const HOST_IFACE = """
pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
pub extern fn fail(msg: String) -> Int
"""

const PLUGIN = """
import host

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
"""

const VALUES_SRC = """
pub record Point {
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
"""

function compile_plugin()
    s = SourceSet(Dict("host" => HOST_IFACE, "plugin" => PLUGIN))
    try
        return compile(s, "plugin")
    finally
        close(s)
    end
end

@testset "Morrow Julia Smoke Tests" begin
    @testset "ABI version" begin
        @test abi_version() == UInt32(1)
        @test ABI_VERSION == UInt32(1)
    end

    @testset "Compile diagnostics JSON and invalid UTF-8" begin
        s = SourceSet()
        try
            add!(s, "main", "pub fn main() -> Int {\n    false\n}\n")
            err_utf8 = try
                add!(s, "bad", UInt8[0xff])
                nothing
            catch e
                e
            end
            @test err_utf8 isa MorrowError
            @test err_utf8.status == Status.UTF8

            err_compile = try
                compile(s, "main")
                nothing
            catch e
                e
            end
            @test err_compile isa CompileError
            @test err_compile.status == Status.COMPILE
            @test occursin("\"ok\":false", err_compile.diagnostics_json)
            @test occursin("\"line\":2", err_compile.diagnostics_json)
        finally
            close(s)
        end
    end

    @testset "Bytecode roundtrip" begin
        s = SourceSet(Dict("main" => "pub fn main() -> Int {\n    6 * 7\n}\n"))
        prog = compile(s, "main")
        close(s)
        image = encode(prog)
        close(prog)

        bad = try
            load_program(image[1:div(length(image), 2)])
            nothing
        catch e
            e
        end
        @test bad isa MorrowError
        @test bad.status == Status.BAD_BYTECODE

        reloaded = load_program(image)
        try
            @test logical_size(reloaded) > 0
            @test encode(reloaded) == image
            linker = Linker()
            inst = instantiate(linker, reloaded)
            try
                @test call_export(inst, "main").value === Int64(42)
                missing_err = try
                    call_export(inst, "missing")
                    nothing
                catch e
                    e
                end
                @test missing_err isa MorrowError
                @test missing_err.status == Status.NOT_FOUND
            finally
                close(inst)
                close(linker)
            end
        finally
            close(reloaded)
        end
    end

    @testset "Schema and static reachability" begin
        prog = compile_plugin()
        try
            @test export_reaches_json(prog, "sum") == "[\"host.log\",\"host.lookup\"]"
            @test export_reaches_json(prog, "spin") == "[]"
            missing_err = try
                export_reaches_json(prog, "missing")
                nothing
            catch e
                e
            end
            @test missing_err isa MorrowError
            @test missing_err.status == Status.NOT_FOUND

            schema = schema_json(prog)
            @test occursin("\"schema_version\":1", schema)
            @test occursin("{\"name\":\"host.lookup\",\"params\":[\"String\"],\"returns\":\"Int\"}", schema)
        finally
            close(prog)
        end
    end

    @testset "Value roundtrip and type distinctions" begin
        s = SourceSet(Dict("main" => VALUES_SRC))
        prog = compile(s, "main")
        close(s)
        linker = Linker()
        inst = instantiate(linker, prog)
        try
            all_val = Record("All", Any[
                nothing,
                true,
                Int64(-9),
                2.5,
                "jl ✓",
                Any["a", "b"],
                Dict(7 => "seven", 1 => "one"),
                Dict("x" => 1),
                Record("Point", Any[1, 0.5]),
                Variant("Shape", "Circle", Any[1.5]),
                option_some(3),
                option_none(),
                result_err("nope"),
            ])
            expected = "All((), true, -9, 2.5, \"jl ✓\", [\"a\", \"b\"], [1: \"one\", 7: \"seven\"], " *
                       "[\"x\": 1], Point(1, 0.5), Shape::Circle(1.5), Some(3), None, Err(\"nope\"))"
            @test canonical(all_val) == expected

            res = call_export(inst, "echo", all_val).value
            @test res isa Record
            @test res.type_name == "All"
            @test res.fields[1] === nothing
            @test res.fields[2] === true
            @test res.fields[3] === Int64(-9)
            @test res.fields[4] === 2.5
            @test res.fields[5] == "jl ✓"
            @test res.fields[6] == Any["a", "b"]
            @test res.fields[7] == Dict{Int64, Any}(1 => "one", 7 => "seven")
            @test res.fields[8] == Dict{String, Any}("x" => Int64(1))
            @test res.fields[9] == Record("Point", Any[Int64(1), 0.5])
            @test res.fields[10] == Variant("Shape", "Circle", Any[1.5])
            @test res.fields[11] == option_some(Int64(3))
            @test res.fields[12] == option_none()
            @test res.fields[13] == result_err("nope")
            @test result_ok(1) == Variant("Result", "Ok", Any[1])
            @test canonical(res) == expected

            # i64 bounds
            @test call_export(inst, "echo_int", I64_MAX).value === I64_MAX
            @test call_export(inst, "echo_int", I64_MIN).value === I64_MIN
            @test_throws OverflowError call_export(inst, "echo_int", Int128(I64_MAX) + 1)
            @test_throws OverflowError call_export(inst, "echo_int", Int128(I64_MIN) - 1)

            # Bool vs Int distinction
            @test call_export(inst, "echo_bool", true).value === true
            @test call_export(inst, "echo_bool", false).value === false
            trap_bi = try
                call_export(inst, "echo_int", true)
                nothing
            catch e
                e
            end
            @test trap_bi isa TrapError
            @test trap_bi.kind == TrapKind.HOST_TYPE_MISMATCH

            # Unit (nothing) vs Option::None distinction
            @test call_export(inst, "echo_unit", nothing).value === nothing
            opt_none = call_export(inst, "echo_opt", option_none()).value
            @test opt_none == Variant("Option", "None", Any[])
            @test opt_none !== nothing
            @test call_export(inst, "echo_opt", option_some(nothing)).value == option_some(nothing)
            trap_un = try
                call_export(inst, "echo_opt", nothing)
                nothing
            catch e
                e
            end
            @test trap_un isa TrapError
            @test trap_un.kind == TrapKind.HOST_TYPE_MISMATCH

            # Reject non-finite floats and mixed/bool map keys
            @test_throws DomainError canonical(Inf)
            @test_throws DomainError canonical(NaN)
            @test_throws ArgumentError canonical(Dict{Any, Any}(1 => "a", "b" => "c"))
            @test_throws ArgumentError canonical(Dict(true => 1))
        finally
            close(inst)
            close(linker)
            close(prog)
        end
    end

    @testset "Linker bind, deferred calls, host errors, and traps" begin
        prog = compile_plugin()
        lookups = String[]
        logged = String[]
        linker = Linker()
        try
            empty_linker = Linker()
            link_err = try
                instantiate(empty_linker, prog)
                nothing
            catch e
                e
            end
            @test link_err isa MorrowError
            @test link_err.status == Status.LINK
            close(empty_linker)

            bind!(linker, "host.lookup", key -> begin
                push!(lookups, key)
                key == "a" ? 10 : 32
            end)
            bind!(linker, "host.log", msg -> begin
                push!(logged, msg)
                nothing
            end)
            bind!(linker, "host.fail", msg -> throw(HostCallError(msg)))

            dup = try
                defer!(linker, "host.fail")
                nothing
            catch e
                e
            end
            @test dup isa MorrowError
            @test dup.status == Status.LINK

            inst = instantiate(linker, prog)
            vm = Vm()
            try
                res = call_export(vm, inst, "sum", "a", "b")
                @test res.value === Int64(42)
                @test lookups == ["a", "b"]
                @test logged == ["a"]
                @test res.stats.fuel_used > 0

                trap = try
                    call_export(vm, inst, "explode", "disk on fire")
                    nothing
                catch e
                    e
                end
                @test trap isa TrapError
                @test trap.kind == TrapKind.HOST_ERROR
                @test trap.message == "disk on fire"
                @test occursin("\"trap\":\"HostError\"", trap.json)

                # VM reusable after trap
                @test call_export(vm, inst, "sum", "a", "b").value === Int64(42)
            finally
                close(vm)
                close(inst)
            end
        finally
            close(linker)
            close(prog)
        end
    end

    @testset "Raw stepped API: start, resume, provide, provide_error, cancel, slicing" begin
        prog = compile_plugin()
        linker = Linker()
        defer!(linker, "host.lookup")
        defer!(linker, "host.log")
        defer!(linker, "host.fail")
        inst = instantiate(linker, prog)
        vm = Vm()
        try
            limits = Limits()
            blocking = call_export(vm, inst, "spin", 250; limits = limits)
            start!(vm, inst, "spin", 250; limits = limits)
            reent = try
                start!(vm, inst, "spin", 250)
                nothing
            catch e
                e
            end
            @test reent isa MorrowError
            @test reent.status == Status.REENTRANT

            slices = 0
            done = nothing
            while true
                slices += 1
                step = resume!(vm, 40)
                if step isa StepDone
                    done = step
                    break
                end
                @test step isa StepYielded
            end
            @test slices > 5
            @test done.value === Int64(250)
            @test done.stats == blocking.stats

            # Raw host calls
            start!(vm, inst, "sum", "a", "b")
            seen = Tuple{String, Vector{Any}}[]
            final_step = nothing
            while true
                step = resume!(vm, 1000)
                if step isa StepDone
                    final_step = step
                    break
                elseif step isa StepHostCall
                    push!(seen, (step.name, step.args))
                    if step.name == "host.log"
                        @test provide!(vm, nothing) === true
                    else
                        @test provide!(vm, step.args[1] == "a" ? 10 : 32) === true
                    end
                end
            end
            @test final_step.value === Int64(42)
            @test seen == [("host.log", Any["a"]), ("host.lookup", Any["a"]), ("host.lookup", Any["b"])]

            # provide_error!
            start!(vm, inst, "sum", "a", "b")
            @test resume!(vm) isa StepHostCall
            @test provide_error!(vm, "log is full") === false
            trap = try
                resume!(vm, 1)
                nothing
            catch e
                e
            end
            @test trap isa TrapError
            @test trap.kind == TrapKind.HOST_ERROR
            @test trap.message == "log is full"

            # Wrong reply type
            start!(vm, inst, "sum", "a", "b")
            @test resume!(vm) isa StepHostCall
            @test provide!(vm, true) === false
            mismatch = try
                resume!(vm, 1)
                nothing
            catch e
                e
            end
            @test mismatch isa TrapError
            @test mismatch.kind == TrapKind.HOST_TYPE_MISMATCH

            # cancel! mid-run
            start!(vm, inst, "spin", 250)
            @test resume!(vm, 5) isa StepYielded
            cancel!(vm)
            after_cancel = try
                resume!(vm, 5)
                nothing
            catch e
                e
            end
            @test after_cancel isa MorrowError
            @test after_cancel.status == Status.INVALID_ARG
        finally
            close(vm)
            close(inst)
            close(linker)
            close(prog)
        end
    end

    @testset "Resource limits: OutOfFuel and OutOfMemory" begin
        prog = compile_plugin()
        linker = Linker()
        defer!(linker, "host.lookup")
        defer!(linker, "host.log")
        defer!(linker, "host.fail")
        inst = instantiate(linker, prog)
        vm = Vm()
        try
            ok = call_export(vm, inst, "spin", 300; limits = Limits())
            fuel_trap = try
                call_export(vm, inst, "spin", 300; limits = Limits(fuel = ok.stats.fuel_used - 1))
                nothing
            catch e
                e
            end
            @test fuel_trap isa TrapError
            @test fuel_trap.kind == TrapKind.OUT_OF_FUEL
            @test fuel_trap.stats.fuel_used == ok.stats.fuel_used - 1
            @test occursin("\"trap\":\"OutOfFuel\"", fuel_trap.json)

            grown = call_export(vm, inst, "grow", 300; limits = Limits())
            @test grown.value == Any[Int64(i) for i in 0:299]
            mem_trap = try
                call_export(vm, inst, "grow", 300; limits = Limits(memory_bytes = grown.stats.mem_peak - 1))
                nothing
            catch e
                e
            end
            @test mem_trap isa TrapError
            @test mem_trap.kind == TrapKind.OUT_OF_MEMORY
        finally
            close(vm)
            close(inst)
            close(linker)
            close(prog)
        end
    end

    @testset "Flight recorder: set_recording!, take_transcript_json!, replay_json" begin
        prog = compile_plugin()
        linker = Linker()
        bind!(linker, "host.log", _ -> nothing)
        bind!(linker, "host.lookup", k -> k == "a" ? 10 : 32)
        defer!(linker, "host.fail")
        inst = instantiate(linker, prog)
        vm = Vm()
        try
            @test take_transcript_json!(vm) === nothing
            set_recording!(vm, true)
            res = call_export(vm, inst, "sum", "a", "b")
            @test res.value === Int64(42)

            transcript = take_transcript_json!(vm)
            @test transcript !== nothing
            @test occursin("\"export\":\"sum\"", transcript)
            @test take_transcript_json!(vm) === nothing

            report = replay_json(prog, transcript)
            @test occursin("\"ok\":true", report)

            bad = try
                replay_json(prog, "{bad json")
                nothing
            catch e
                e
            end
            @test bad isa MorrowError
            @test bad.status == Status.INVALID_ARG
            @test !isempty(bad.message)
        finally
            close(vm)
            close(inst)
            close(linker)
            close(prog)
        end
    end
end
