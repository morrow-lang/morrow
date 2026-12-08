# frozen_string_literal: true

$LOAD_PATH.unshift(File.expand_path("../lib", __dir__))
require "json"
require "morrow"

# Minimal zero-dependency test runner.
module SmokeRunner
  @tests = []

  def self.test(name, &block)
    @tests << [name, block]
  end

  def assert(cond, msg = "assertion failed")
    raise msg unless cond
  end

  def assert_equal(expected, actual, msg = nil)
    return if expected == actual

    raise "#{msg ? "#{msg}: " : ''}expected #{expected.inspect}, got #{actual.inspect}"
  end

  def assert_raises(klass)
    yield
    raise "expected #{klass} to be raised, but nothing was raised"
  rescue klass => e
    e
  end

  def self.run!
    passed = 0
    failed = 0
    @tests.each do |name, block|
      block.call
      passed += 1
      puts "  PASS  #{name}"
    rescue Exception => e
      failed += 1
      puts "  FAIL  #{name}: #{e.class}: #{e.message}"
      puts e.backtrace.first(5).map { |l| "        #{l}" }.join("\n")
    end
    puts "\nRuby smoke tests: #{passed} passed, #{failed} failed (total #{@tests.length})"
    exit(failed == 0 ? 0 : 1)
  end
end

include SmokeRunner

HOST_IFACE = <<~MORROW
  pub extern fn lookup(key: String) -> Int
  pub extern fn log(msg: String) -> Unit
  pub extern fn fail(msg: String) -> Int
MORROW

PLUGIN = <<~MORROW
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

VALUES_SRC = <<~MORROW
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

def compile_plugin
  Morrow::SourceSet.open("host" => HOST_IFACE, "plugin" => PLUGIN) do |s|
    s.compile("plugin")
  end
end

SmokeRunner.test("abi version is 1") do
  assert_equal 1, Morrow.abi_version
  assert_equal 1, Morrow::ABI_VERSION
end

SmokeRunner.test("compile diagnostics JSON and invalid UTF-8") do
  Morrow::SourceSet.open do |sources|
    sources.add("main", "pub fn main() -> Int {\n    false\n}\n")
    bad = assert_raises(Morrow::MorrowError) { sources.add("bad", "\xff".b) }
    assert_equal Morrow::Status::UTF8, bad.status

    err = assert_raises(Morrow::CompileError) { sources.compile("main") }
    assert_equal Morrow::Status::COMPILE, err.status
    assert err.diagnostics_json.include?('"ok":false')
    assert err.diagnostics_json.include?('"line":2')
    assert_equal false, err.diagnostics["ok"]
  end
end

SmokeRunner.test("bytecode encode and decode roundtrip") do
  prog = Morrow::SourceSet.open("main" => "pub fn main() -> Int {\n    6 * 7\n}\n") { |s| s.compile("main") }
  image = prog.encode
  prog.close

  bad = assert_raises(Morrow::MorrowError) { Morrow::Program.load(image[0, image.bytesize / 2]) }
  assert_equal Morrow::Status::BAD_BYTECODE, bad.status

  reloaded = Morrow::Program.load(image)
  begin
    assert reloaded.logical_size > 0
    assert_equal image, reloaded.encode
    Morrow::Linker.open do |linker|
      inst = linker.instantiate(reloaded)
      begin
        assert_equal 42, inst.call("main").value
        missing = assert_raises(Morrow::MorrowError) { inst.call("missing") }
        assert_equal Morrow::Status::NOT_FOUND, missing.status
      ensure
        inst.close
      end
    end
  ensure
    reloaded.close
  end
end

SmokeRunner.test("schema and static reachability") do
  prog = compile_plugin
  begin
    assert_equal '["host.log","host.lookup"]', prog.export_reaches_json("sum")
    assert_equal ["host.log", "host.lookup"], prog.export_reaches("sum")
    assert_equal [], prog.export_reaches("spin")

    missing = assert_raises(Morrow::MorrowError) { prog.export_reaches("missing") }
    assert_equal Morrow::Status::NOT_FOUND, missing.status

    schema_text = prog.schema_json
    assert schema_text.include?('"schema_version":1')
    schema = prog.schema
    assert_equal 1, schema["schema_version"]
    exports = schema["exports"].each_with_object({}) { |e, h| h[e["name"]] = e }
    assert_equal ["host.log", "host.lookup"], exports["sum"]["may_call"]
    externs = schema["externs"].each_with_object({}) { |e, h| h[e["name"]] = e }
    assert_equal({ "name" => "host.lookup", "params" => ["String"], "returns" => "Int" }, externs["host.lookup"])
  ensure
    prog.close
  end
end

SmokeRunner.test("all value types roundtrip and type distinctions") do
  prog = Morrow::SourceSet.open("main" => VALUES_SRC) { |s| s.compile("main") }
  linker = Morrow::Linker.new
  inst = linker.instantiate(prog)
  begin
    all_val = Morrow::Record.new(
      "All",
      [
        nil,
        true,
        -9,
        2.5,
        "rb ✓",
        %w[a b],
        { 7 => "seven", 1 => "one" },
        { "x" => 1 },
        Morrow::Record.new("Point", [1, 0.5]),
        Morrow::Variant.new("Shape", "Circle", [1.5]),
        Morrow::Option.some(3),
        Morrow::Option.none,
        Morrow::Result.err("nope")
      ]
    )
    expected = 'All((), true, -9, 2.5, "rb ✓", ["a", "b"], [1: "one", 7: "seven"], ' \
               '["x": 1], Point(1, 0.5), Shape::Circle(1.5), Some(3), None, Err("nope"))'
    assert_equal expected, Morrow.canonical(all_val)

    res = inst.call("echo", all_val).value
    assert res.is_a?(Morrow::Record)
    assert_equal "All", res.type_name
    assert_equal nil, res.fields[0]
    assert_equal true, res.fields[1]
    assert_equal(-9, res.fields[2])
    assert_equal 2.5, res.fields[3]
    assert_equal "rb ✓", res.fields[4]
    assert_equal %w[a b], res.fields[5]
    assert_equal [[1, "one"], [7, "seven"]], res.fields[6].to_a
    assert_equal({ "x" => 1 }, res.fields[7])
    assert_equal Morrow::Record.new("Point", [1, 0.5]), res.fields[8]
    assert_equal Morrow::Variant.new("Shape", "Circle", [1.5]), res.fields[9]
    assert_equal Morrow::Option.some(3), res.fields[10]
    assert_equal Morrow::Option.none, res.fields[11]
    assert_equal Morrow::Result.err("nope"), res.fields[12]
    assert_equal Morrow::Variant.new("Result", "Ok", [1]), Morrow::Result.ok(1)
    assert_equal expected, Morrow.canonical(res)

    # i64 bounds
    assert_equal Morrow::I64_MAX, inst.call("echo_int", Morrow::I64_MAX).value
    assert_equal Morrow::I64_MIN, inst.call("echo_int", Morrow::I64_MIN).value
    assert_raises(RangeError) { inst.call("echo_int", Morrow::I64_MAX + 1) }
    assert_raises(RangeError) { inst.call("echo_int", Morrow::I64_MIN - 1) }

    # Bool vs Int distinction
    assert_equal true, inst.call("echo_bool", true).value
    assert_equal false, inst.call("echo_bool", false).value
    trap_bi = assert_raises(Morrow::TrapError) { inst.call("echo_int", true) }
    assert_equal Morrow::TrapKind::HOST_TYPE_MISMATCH, trap_bi.kind

    # Unit (nil) vs Option::None distinction
    assert_equal nil, inst.call("echo_unit", nil).value
    opt_none = inst.call("echo_opt", Morrow::Option.none).value
    assert_equal Morrow::Variant.new("Option", "None", []), opt_none
    assert !opt_none.nil?
    assert_equal Morrow::Option.some(nil), inst.call("echo_opt", Morrow::Option.some(nil)).value
    trap_un = assert_raises(Morrow::TrapError) { inst.call("echo_opt", nil) }
    assert_equal Morrow::TrapKind::HOST_TYPE_MISMATCH, trap_un.kind

    # Non-finite float & bad map keys rejected
    assert_raises(ArgumentError) { Morrow.canonical(Float::INFINITY) }
    assert_raises(ArgumentError) { Morrow.canonical(Float::NAN) }
    assert_raises(TypeError) { Morrow.canonical({ 1 => "a", "b" => "c" }) }
    assert_raises(TypeError) { Morrow.canonical({ true => 1 }) }
  ensure
    inst.close
    linker.close
    prog.close
  end
end

SmokeRunner.test("linker bind, deferred calls, host errors, and traps") do
  prog = compile_plugin
  lookups = []
  logged = []
  linker = Morrow::Linker.new
  begin
    empty = Morrow::Linker.new
    link_err = assert_raises(Morrow::MorrowError) { empty.instantiate(prog) }
    assert_equal Morrow::Status::LINK, link_err.status
    empty.close

    linker.bind("host.lookup") do |key|
      lookups << key
      key == "a" ? 10 : 32
    end
    linker.bind("host.log") { |msg| logged << msg; nil }
    linker.bind("host.fail") { |msg| raise Morrow::HostCallError.new(msg) }

    dup = assert_raises(Morrow::MorrowError) { linker.defer("host.fail") }
    assert_equal Morrow::Status::LINK, dup.status

    inst = linker.instantiate(prog)
    Morrow::Vm.open do |vm|
      res = vm.call(inst, "sum", "a", "b")
      assert_equal 42, res.value
      assert_equal %w[a b], lookups
      assert_equal %w[a], logged
      assert res.stats.fuel_used > 0

      trap = assert_raises(Morrow::TrapError) { vm.call(inst, "explode", "disk on fire") }
      assert_equal Morrow::TrapKind::HOST_ERROR, trap.kind
      assert_equal "disk on fire", trap.message
      assert trap.json.include?('"trap":"HostError"')

      # VM is reusable after a trap
      assert_equal 42, vm.call(inst, "sum", "a", "b").value
    end
    inst.close
  ensure
    linker.close
    prog.close
  end
end

SmokeRunner.test("raw stepped API: start, resume, provide, provide_error, cancel, slicing") do
  prog = compile_plugin
  linker = Morrow::Linker.new
  linker.defer("host.lookup").defer("host.log").defer("host.fail")
  inst = linker.instantiate(prog)
  Morrow::Vm.open do |vm|
    # Fuel slicing matches blocking call
    limits = Morrow::Limits.new
    blocking = vm.call(inst, "spin", 250, limits: limits)
    vm.start(inst, "spin", 250, limits: limits)
    reent = assert_raises(Morrow::MorrowError) { vm.start(inst, "spin", 250) }
    assert_equal Morrow::Status::REENTRANT, reent.status
    slices = 0
    done = nil
    loop do
      slices += 1
      step = vm.resume(40)
      if step.is_a?(Morrow::StepDone)
        done = step
        break
      end
      assert step.is_a?(Morrow::StepYielded)
    end
    assert slices > 5
    assert_equal 250, done.value
    assert_equal blocking.stats, done.stats

    # Raw deferred host calls
    vm.start(inst, "sum", "a", "b")
    seen = []
    final = nil
    loop do
      step = vm.resume(1000)
      if step.is_a?(Morrow::StepDone)
        final = step
        break
      end
      if step.is_a?(Morrow::StepHostCall)
        seen << [step.name, step.args]
        if step.name == "host.log"
          assert_equal true, vm.provide(nil)
        else
          assert_equal true, vm.provide(step.args[0] == "a" ? 10 : 32)
        end
      end
    end
    assert_equal 42, final.value
    assert_equal [["host.log", ["a"]], ["host.lookup", ["a"]], ["host.lookup", ["b"]]], seen

    # provide_error
    vm.start(inst, "sum", "a", "b")
    assert vm.resume.is_a?(Morrow::StepHostCall)
    assert_equal false, vm.provide_error("log is full")
    trap = assert_raises(Morrow::TrapError) { vm.resume(1) }
    assert_equal Morrow::TrapKind::HOST_ERROR, trap.kind
    assert_equal "log is full", trap.message

    # HostTypeMismatch on wrong reply type
    vm.start(inst, "sum", "a", "b")
    assert vm.resume.is_a?(Morrow::StepHostCall)
    assert_equal false, vm.provide(true)
    mismatch = assert_raises(Morrow::TrapError) { vm.resume(1) }
    assert_equal Morrow::TrapKind::HOST_TYPE_MISMATCH, mismatch.kind

    # Cancel mid-run
    vm.start(inst, "spin", 250)
    assert vm.resume(5).is_a?(Morrow::StepYielded)
    vm.cancel
    after_cancel = assert_raises(Morrow::MorrowError) { vm.resume(5) }
    assert_equal Morrow::Status::INVALID_ARG, after_cancel.status
  end
  inst.close
  linker.close
  prog.close
end

SmokeRunner.test("resource limits: OutOfFuel and OutOfMemory traps") do
  prog = compile_plugin
  linker = Morrow::Linker.new
  linker.defer("host.lookup").defer("host.log").defer("host.fail")
  inst = linker.instantiate(prog)
  Morrow::Vm.open do |vm|
    ok = vm.call(inst, "spin", 300, limits: Morrow::Limits.new)
    fuel_trap = assert_raises(Morrow::TrapError) do
      vm.call(inst, "spin", 300, limits: Morrow::Limits.new(fuel: ok.stats.fuel_used - 1))
    end
    assert_equal Morrow::TrapKind::OUT_OF_FUEL, fuel_trap.kind
    assert_equal ok.stats.fuel_used - 1, fuel_trap.stats.fuel_used
    assert fuel_trap.json.include?('"trap":"OutOfFuel"')

    grown = vm.call(inst, "grow", 300, limits: Morrow::Limits.new)
    assert_equal (0...300).to_a, grown.value
    mem_trap = assert_raises(Morrow::TrapError) do
      vm.call(inst, "grow", 300, limits: Morrow::Limits.new(memory_bytes: grown.stats.mem_peak - 1))
    end
    assert_equal Morrow::TrapKind::OUT_OF_MEMORY, mem_trap.kind
  end
  inst.close
  linker.close
  prog.close
end

SmokeRunner.test("flight recorder: set_recording, take_transcript_json, replay_json") do
  prog = compile_plugin
  linker = Morrow::Linker.new
  linker.bind("host.log") { |_m| nil }
  linker.bind("host.lookup") { |k| k == "a" ? 10 : 32 }
  linker.defer("host.fail")
  inst = linker.instantiate(prog)
  Morrow::Vm.open do |vm|
    assert_equal nil, vm.take_transcript_json
    vm.set_recording(true)
    res = vm.call(inst, "sum", "a", "b")
    assert_equal 42, res.value

    transcript = vm.take_transcript_json
    assert !transcript.nil?
    assert transcript.include?('"export":"sum"')
    assert_equal nil, vm.take_transcript_json

    report_json = prog.replay_json(transcript)
    assert report_json.include?('"ok":true')
    report = prog.replay(transcript)
    assert_equal true, report["ok"]

    bad_replay = assert_raises(Morrow::MorrowError) { prog.replay_json("{bad json") }
    assert_equal Morrow::Status::INVALID_ARG, bad_replay.status
    assert !bad_replay.message.empty?
  end
  inst.close
  linker.close
  prog.close
end

SmokeRunner.run!
