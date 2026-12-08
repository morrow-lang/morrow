require "spec"
require "../src/morrow"

HOST_IFACE = <<-MORROW
pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
pub extern fn fail(msg: String) -> Int
MORROW

PLUGIN = <<-MORROW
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
MORROW

VALUES_SRC = <<-MORROW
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
MORROW

def compile_plugin : Morrow::Program
  s = Morrow::SourceSet.new({"host" => HOST_IFACE, "plugin" => PLUGIN})
  begin
    s.compile("plugin")
  ensure
    s.close
  end
end

describe Morrow do
  it "reports ABI version 1" do
    Morrow.abi_version.should eq(1_u32)
    Morrow::ABI_VERSION.should eq(1_u32)
  end

  it "returns diagnostics JSON on compile error and rejects invalid UTF-8" do
    s = Morrow::SourceSet.new
    begin
      s.add("main", "pub fn main() -> Int {\n    false\n}\n")
      utf8_err = expect_raises(Morrow::Error) { s.add_bytes("bad", Bytes[0xff_u8]) }
      utf8_err.status.should eq(Morrow::Status::Utf8)

      comp_err = expect_raises(Morrow::CompileError) { s.compile("main") }
      comp_err.status.should eq(Morrow::Status::Compile)
      comp_err.diagnostics_json.should contain(%("ok":false))
      comp_err.diagnostics_json.should contain(%("line":2))
      comp_err.diagnostics.not_nil!["ok"].as_bool.should be_false
    ensure
      s.close
    end
  end

  it "roundtrips MRB bytecode encode and decode" do
    s = Morrow::SourceSet.new({"main" => "pub fn main() -> Int {\n    6 * 7\n}\n"})
    prog = s.compile("main")
    s.close
    image = prog.encode
    prog.close

    bad = expect_raises(Morrow::Error) { Morrow::Program.load(image[0, image.size // 2]) }
    bad.status.should eq(Morrow::Status::BadBytecode)

    reloaded = Morrow::Program.load(image)
    begin
      reloaded.logical_size.should be > 0_u64
      reloaded.encode.should eq(image)
      linker = Morrow::Linker.new
      inst = linker.instantiate(reloaded)
      begin
        inst.call("main").value.as_i64.should eq(42_i64)
        missing = expect_raises(Morrow::Error) { inst.call("missing") }
        missing.status.should eq(Morrow::Status::NotFound)
      ensure
        inst.close
        linker.close
      end
    ensure
      reloaded.close
    end
  end

  it "exposes schema and static reachability" do
    prog = compile_plugin
    begin
      prog.export_reaches_json("sum").should eq(%(["host.log","host.lookup"]))
      prog.export_reaches("sum").should eq(["host.log", "host.lookup"])
      prog.export_reaches("spin").should eq([] of String)
      missing = expect_raises(Morrow::Error) { prog.export_reaches("missing") }
      missing.status.should eq(Morrow::Status::NotFound)

      schema_text = prog.schema_json
      schema_text.should contain(%("schema_version":1))
      schema = prog.schema
      schema["schema_version"].as_i.should eq(1)
    ensure
      prog.close
    end
  end

  it "roundtrips all value types with distinct Bool/Int and Unit/None" do
    s = Morrow::SourceSet.new({"main" => VALUES_SRC})
    prog = s.compile("main")
    s.close
    linker = Morrow::Linker.new
    inst = linker.instantiate(prog)
    begin
      all_val = Morrow::Value.record("All", [
        Morrow::Value.unit,
        Morrow::Value.bool(true),
        Morrow::Value.int(-9_i64),
        Morrow::Value.float(2.5),
        Morrow::Value.string("cr ✓"),
        Morrow::Value.list([Morrow::Value.string("a"), Morrow::Value.string("b")]),
        Morrow::Value.int_map({7_i64 => Morrow::Value.string("seven"), 1_i64 => Morrow::Value.string("one")}),
        Morrow::Value.str_map({"x" => Morrow::Value.int(1_i64)}),
        Morrow::Value.record("Point", [Morrow::Value.int(1_i64), Morrow::Value.float(0.5)]),
        Morrow::Value.variant("Shape", "Circle", [Morrow::Value.float(1.5)]),
        Morrow::Value.some(Morrow::Value.int(3_i64)),
        Morrow::Value.none,
        Morrow::Value.err(Morrow::Value.string("nope")),
      ])
      expected = %(All((), true, -9, 2.5, "cr ✓", ["a", "b"], [1: "one", 7: "seven"], ["x": 1], Point(1, 0.5), Shape::Circle(1.5), Some(3), None, Err("nope")))
      all_val.canonical.should eq(expected)

      res = inst.call("echo", [all_val]).value
      rec = res.as_record
      rec.type_name.should eq("All")
      rec.fields[0].unit?.should be_true
      rec.fields[1].as_bool.should be_true
      rec.fields[2].as_i64.should eq(-9_i64)
      rec.fields[3].as_f64.should eq(2.5)
      rec.fields[4].as_s.should eq("cr ✓")
      rec.fields[5].as_a.should eq([Morrow::Value.string("a"), Morrow::Value.string("b")])
      rec.fields[6].as_int_h.should eq({1_i64 => Morrow::Value.string("one"), 7_i64 => Morrow::Value.string("seven")})
      rec.fields[7].as_str_h.should eq({"x" => Morrow::Value.int(1_i64)})
      rec.fields[8].should eq(Morrow::Value.record("Point", [Morrow::Value.int(1_i64), Morrow::Value.float(0.5)]))
      rec.fields[9].should eq(Morrow::Value.variant("Shape", "Circle", [Morrow::Value.float(1.5)]))
      rec.fields[10].should eq(Morrow::Value.some(Morrow::Value.int(3_i64)))
      rec.fields[11].should eq(Morrow::Value.none)
      rec.fields[12].should eq(Morrow::Value.err(Morrow::Value.string("nope")))
      Morrow::Value.ok(Morrow::Value.int(1_i64)).should eq(Morrow::Value.variant("Result", "Ok", [Morrow::Value.int(1_i64)]))
      res.canonical.should eq(expected)

      # i64 bounds
      inst.call("echo_int", [Morrow::Value.int(Int64::MAX)]).value.as_i64.should eq(Int64::MAX)
      inst.call("echo_int", [Morrow::Value.int(Int64::MIN)]).value.as_i64.should eq(Int64::MIN)

      # Bool vs Int
      inst.call("echo_bool", [Morrow::Value.bool(true)]).value.as_bool.should be_true
      inst.call("echo_bool", [Morrow::Value.bool(false)]).value.as_bool.should be_false
      trap_bi = expect_raises(Morrow::TrapError) { inst.call("echo_int", [Morrow::Value.bool(true)]) }
      trap_bi.kind.should eq(Morrow::TrapKind::HostTypeMismatch)

      # Unit vs Option::None
      inst.call("echo_unit", [Morrow::Value.unit]).value.unit?.should be_true
      opt_none = inst.call("echo_opt", [Morrow::Value.none]).value
      opt_none.should eq(Morrow::Value.none)
      opt_none.unit?.should be_false
      inst.call("echo_opt", [Morrow::Value.some(Morrow::Value.unit)]).value.should eq(Morrow::Value.some(Morrow::Value.unit))
      trap_un = expect_raises(Morrow::TrapError) { inst.call("echo_opt", [Morrow::Value.unit]) }
      trap_un.kind.should eq(Morrow::TrapKind::HostTypeMismatch)

      # Non-finite float rejected by ABI
      nf1 = expect_raises(Morrow::Error) { Morrow.canonical(Morrow::Value.float(Float64::INFINITY)) }
      nf1.status.should eq(Morrow::Status::NonFinite)
      nf2 = expect_raises(Morrow::Error) { Morrow.canonical(Morrow::Value.float(Float64::NAN)) }
      nf2.status.should eq(Morrow::Status::NonFinite)
    ensure
      inst.close
      linker.close
      prog.close
    end
  end

  it "runs bound host functions, handles HostError traps, and reuses VM" do
    prog = compile_plugin
    lookups = [] of String
    logged = [] of String
    linker = Morrow::Linker.new
    begin
      empty = Morrow::Linker.new
      link_err = expect_raises(Morrow::Error) { empty.instantiate(prog) }
      link_err.status.should eq(Morrow::Status::Link)
      empty.close

      linker.bind("host.lookup") do |args|
        key = args[0].as_s
        lookups << key
        Morrow::Value.int(key == "a" ? 10_i64 : 32_i64)
      end
      linker.bind("host.log") do |args|
        logged << args[0].as_s
        Morrow::Value.unit
      end
      linker.bind("host.fail") do |args|
        raise Morrow::HostCallError.new(args[0].as_s)
      end

      dup = expect_raises(Morrow::Error) { linker.defer("host.fail") }
      dup.status.should eq(Morrow::Status::Link)

      inst = linker.instantiate(prog)
      vm = Morrow::Vm.new
      begin
        res = vm.call(inst, "sum", [Morrow::Value.string("a"), Morrow::Value.string("b")])
        res.value.as_i64.should eq(42_i64)
        lookups.should eq(["a", "b"])
        logged.should eq(["a"])
        res.stats.fuel_used.should be > 0_u64

        trap = expect_raises(Morrow::TrapError) { vm.call(inst, "explode", [Morrow::Value.string("disk on fire")]) }
        trap.kind.should eq(Morrow::TrapKind::HostError)
        trap.message.should eq("disk on fire")
        trap.json.should contain(%("trap":"HostError"))

        vm.call(inst, "sum", [Morrow::Value.string("a"), Morrow::Value.string("b")]).value.as_i64.should eq(42_i64)
      ensure
        vm.close
        inst.close
      end
    ensure
      linker.close
      prog.close
    end
  end

  it "supports raw stepped execution: start, resume, provide, provide_error, cancel, slicing" do
    prog = compile_plugin
    linker = Morrow::Linker.new
    linker.defer("host.lookup").defer("host.log").defer("host.fail")
    inst = linker.instantiate(prog)
    vm = Morrow::Vm.new
    begin
      limits = Morrow::Limits.new
      blocking = vm.call(inst, "spin", [Morrow::Value.int(250_i64)], limits: limits)
      vm.start(inst, "spin", [Morrow::Value.int(250_i64)], limits: limits)
      reent = expect_raises(Morrow::Error) { vm.start(inst, "spin", [Morrow::Value.int(250_i64)]) }
      reent.status.should eq(Morrow::Status::Reentrant)

      slices = 0
      done : Morrow::StepDone? = nil
      loop do
        slices += 1
        step = vm.resume(40_u64)
        case step
        when Morrow::StepDone
          done = step
          break
        when Morrow::StepYielded
          next
        else
          fail "unexpected step #{step}"
        end
      end
      slices.should be > 5
      done.not_nil!.value.as_i64.should eq(250_i64)
      done.not_nil!.stats.should eq(blocking.stats)

      # Deferred host calls
      vm.start(inst, "sum", [Morrow::Value.string("a"), Morrow::Value.string("b")])
      seen = [] of Tuple(String, Array(Morrow::Value))
      final_val : Morrow::Value? = nil
      loop do
        step = vm.resume(1000_u64)
        case step
        when Morrow::StepDone
          final_val = step.value
          break
        when Morrow::StepHostCall
          seen << {step.name, step.args}
          if step.name == "host.log"
            vm.provide(Morrow::Value.unit).should be_true
          else
            vm.provide(Morrow::Value.int(step.args[0].as_s == "a" ? 10_i64 : 32_i64)).should be_true
          end
        end
      end
      final_val.not_nil!.as_i64.should eq(42_i64)
      seen.should eq([
        {"host.log", [Morrow::Value.string("a")]},
        {"host.lookup", [Morrow::Value.string("a")]},
        {"host.lookup", [Morrow::Value.string("b")]},
      ])

      # provide_error
      vm.start(inst, "sum", [Morrow::Value.string("a"), Morrow::Value.string("b")])
      vm.resume.should be_a(Morrow::StepHostCall)
      vm.provide_error("log is full").should be_false
      trap = expect_raises(Morrow::TrapError) { vm.resume(1_u64) }
      trap.kind.should eq(Morrow::TrapKind::HostError)
      trap.message.should eq("log is full")

      # HostTypeMismatch
      vm.start(inst, "sum", [Morrow::Value.string("a"), Morrow::Value.string("b")])
      vm.resume.should be_a(Morrow::StepHostCall)
      vm.provide(Morrow::Value.bool(true)).should be_false
      mismatch = expect_raises(Morrow::TrapError) { vm.resume(1_u64) }
      mismatch.kind.should eq(Morrow::TrapKind::HostTypeMismatch)

      # cancel
      vm.start(inst, "spin", [Morrow::Value.int(250_i64)])
      vm.resume(5_u64).should be_a(Morrow::StepYielded)
      vm.cancel
      after = expect_raises(Morrow::Error) { vm.resume(5_u64) }
      after.status.should eq(Morrow::Status::InvalidArg)
    ensure
      vm.close
      inst.close
      linker.close
      prog.close
    end
  end

  it "enforces fuel and memory resource limits" do
    prog = compile_plugin
    linker = Morrow::Linker.new
    linker.defer("host.lookup").defer("host.log").defer("host.fail")
    inst = linker.instantiate(prog)
    vm = Morrow::Vm.new
    begin
      ok = vm.call(inst, "spin", [Morrow::Value.int(300_i64)], limits: Morrow::Limits.new)
      fuel_trap = expect_raises(Morrow::TrapError) do
        vm.call(inst, "spin", [Morrow::Value.int(300_i64)], limits: Morrow::Limits.new(fuel: ok.stats.fuel_used - 1))
      end
      fuel_trap.kind.should eq(Morrow::TrapKind::OutOfFuel)
      fuel_trap.stats.fuel_used.should eq(ok.stats.fuel_used - 1)
      fuel_trap.json.should contain(%("trap":"OutOfFuel"))

      grown = vm.call(inst, "grow", [Morrow::Value.int(300_i64)], limits: Morrow::Limits.new)
      grown.value.as_a.size.should eq(300)
      mem_trap = expect_raises(Morrow::TrapError) do
        vm.call(inst, "grow", [Morrow::Value.int(300_i64)], limits: Morrow::Limits.new(memory_bytes: grown.stats.mem_peak - 1))
      end
      mem_trap.kind.should eq(Morrow::TrapKind::OutOfMemory)
    ensure
      vm.close
      inst.close
      linker.close
      prog.close
    end
  end

  it "records and replays transcripts offline" do
    prog = compile_plugin
    linker = Morrow::Linker.new
    linker.bind("host.log") { |_| Morrow::Value.unit }
    linker.bind("host.lookup") { |args| Morrow::Value.int(args[0].as_s == "a" ? 10_i64 : 32_i64) }
    linker.defer("host.fail")
    inst = linker.instantiate(prog)
    vm = Morrow::Vm.new
    begin
      vm.take_transcript_json.should be_nil
      vm.set_recording(true)
      res = vm.call(inst, "sum", [Morrow::Value.string("a"), Morrow::Value.string("b")])
      res.value.as_i64.should eq(42_i64)

      transcript = vm.take_transcript_json
      transcript.should_not be_nil
      transcript.not_nil!.should contain(%("export":"sum"))
      vm.take_transcript_json.should be_nil

      report_json = prog.replay_json(transcript.not_nil!)
      report_json.should contain(%("ok":true))
      prog.replay(transcript.not_nil!)["ok"].as_bool.should be_true

      bad = expect_raises(Morrow::Error) { prog.replay_json("{bad json") }
      bad.status.should eq(Morrow::Status::InvalidArg)
      bad.message.not_nil!.empty?.should be_false
    ensure
      vm.close
      inst.close
      linker.close
      prog.close
    end
  end
end
