## Smoke test suite for the Morrow Nim binding.
##
## Build and run from the repository root after `cargo build -p morrow-ffi`:
##
##   mise x nim@2.4.2 -- nim c -r --path:nim/src \
##     --passL:target/debug/libmorrow_ffi.a --passL:-lpthread --passL:-ldl --passL:-lm \
##     --out:/tmp/morrow_nim_smoke nim/tests/smoke_test.nim

import std/[math, options, strutils]
import morrow

var
  passed = 0
  failed = 0

proc runTest(name: string, body: proc()) =
  try:
    body()
    inc passed
    echo "  PASS: ", name
  except CatchableError as e:
    inc failed
    stderr.writeLine("  FAIL: ", name, " -> ", e.msg)

proc check(cond: bool, msg = "assertion failed") =
  if not cond:
    raise newException(AssertionDefect, msg)

proc compileModules(modules: openArray[(string, string)], root: string): Program =
  var sources = newSourceSet()
  for (name, text) in modules:
    sources.add(name, text)
  sources.compile(root)

const
  HostIface = """
pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
pub extern fn fail(msg: String) -> Int
"""

  PluginSrc = """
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

echo "Running Morrow Nim binding smoke tests..."

runTest("abi version") do ():
  check(abiVersion() == 1'u32, "abiVersion must equal 1")
  check(abiVersion() == MorrowAbiVersion, "abiVersion must match MorrowAbiVersion")

runTest("source set and compile diagnostics json") do ():
  var sources = newSourceSet()
  sources.add("main", "pub fn main() -> Int {\n    false\n}\n")

  var gotUtf8 = false
  try:
    sources.add("bad", "\xff")
  except MorrowError as e:
    gotUtf8 = (e.status == msErrUtf8)
  check(gotUtf8, "invalid UTF-8 must fail with msErrUtf8")

  var gotCompile = false
  try:
    discard sources.compile("main")
  except MorrowError as e:
    gotCompile = (e.status == msErrCompile) and
      ("\"ok\":false" in e.diagnosticsJson) and
      ("\"line\":2" in e.diagnosticsJson)
  check(gotCompile, "compile error must return diagnostics JSON")

runTest("bytecode encode and decode roundtrip") do ():
  let prog = compileModules([("main", "pub fn main() -> Int {\n    6 * 7\n}\n")], "main")
  let image = prog.encode()
  check(image.len > 0, "encoded bytecode must be non-empty")

  var gotBad = false
  try:
    discard loadProgram(image[0 ..< (image.len div 2)])
  except MorrowError as e:
    gotBad = (e.status == msErrBadBytecode)
  check(gotBad, "truncated bytecode must fail with msErrBadBytecode")

  let reloaded = loadProgram(image)
  check(reloaded.logicalSize() > 0'u64, "logicalSize must be positive")

  let linker = newLinker()
  let inst = linker.instantiate(reloaded)
  var vm = newVm()
  let outcome = vm.call(inst, "main")
  check(outcome.value.view().asInt() == 42'i64, "expected 42")
  check(outcome.stats.fuelUsed > 0'u64, "fuelUsed must be positive")

  var gotNotFound = false
  try:
    discard vm.call(inst, "missing")
  except MorrowError as e:
    gotNotFound = (e.status == msErrNotFound)
  check(gotNotFound, "missing export must fail with msErrNotFound")

runTest("schema and static reachability") do ():
  let prog = compileModules([("host", HostIface), ("plugin", PluginSrc)], "plugin")

  let sumReaches = prog.exportReachesJson("sum")
  check(sumReaches == "[\"host.log\",\"host.lookup\"]", "unexpected reaches: " & sumReaches)

  let spinReaches = prog.exportReachesJson("spin")
  check(spinReaches == "[]", "unexpected reaches for spin: " & spinReaches)

  var gotNotFound = false
  try:
    discard prog.exportReachesJson("missing")
  except MorrowError as e:
    gotNotFound = (e.status == msErrNotFound)
  check(gotNotFound, "unknown export reachability must fail with msErrNotFound")

  let schema = prog.schemaJson()
  check("\"schema_version\":1" in schema, "schema must include schema_version")
  check("\"name\":\"host.lookup\"" in schema, "schema must include host.lookup")
  check("\"name\":\"sum\"" in schema, "schema must include sum")

runTest("value roundtrip across all types and i64 bounds") do ():
  const src = """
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
    min_i: Int,
    max_i: Int,
    ratio: Float,
    name: String,
    tags: List<String>,
    ids: Map<Int, String>,
    names: Map<String, Int>,
    origin: Point,
    shape: Shape,
    some_v: Option<Int>,
    none_v: Option<Unit>,
    ok_v: Result<Int, String>,
    err_v: Result<Int, String>,
}

pub fn echo(a: All) -> All {
    a
}
"""
  let prog = compileModules([("main", src)], "main")
  let linker = newLinker()
  let inst = linker.instantiate(prog)
  var vm = newVm()

  var gotInf = false
  try:
    discard newFloat(Inf)
  except MorrowError as e:
    gotInf = (e.status == msErrNonFinite)
  check(gotInf, "Inf must fail with msErrNonFinite")

  var gotNan = false
  try:
    discard newFloat(NaN)
  except MorrowError as e:
    gotNan = (e.status == msErrNonFinite)
  check(gotNan, "NaN must fail with msErrNonFinite")

  var tags = newList()
  tags.push(newString("a"))
  tags.push(newString("b"))

  var ids = newMap()
  ids.insert(7'i64, newString("seven"))
  ids.insert(1'i64, newString("one"))

  var gotMixed = false
  try:
    ids.insert("x", newUnit())
  except MorrowError as e:
    gotMixed = (e.status == msErrType)
  check(gotMixed, "mixed map keys must fail with msErrType")

  var names = newMap()
  names.insert("x", newInt(1))

  var ptFields = [newInt(1), newFloat(0.5)]
  var point = newRecord("Point", ptFields)

  var circleFields = [newFloat(1.5)]
  var circle = newVariant("Shape", "Circle", circleFields)

  var allFields = [
    newUnit(),
    newBool(true),
    newInt(low(int64)),
    newInt(high(int64)),
    newFloat(2.5),
    newString("nim"),
    move(tags),
    move(ids),
    move(names),
    move(point),
    move(circle),
    newSome(newInt(3)),
    newNone(),
    newOk(newInt(99)),
    newErr(newString("oops"))
  ]
  let all = newRecord("All", allFields)
  let expected = all.view().formatCanonical()
  let cloned = all.view().clone()
  check(cloned.view().formatCanonical() == expected, "clone must preserve canonical form")

  let outcome = vm.call(inst, "echo", [all.view()])
  let r = outcome.value.view()
  check(r.formatCanonical() == expected, "roundtrip canonical mismatch")
  check(r.kind() == mvkRecord, "expected record")
  check(r.typeName() == "All", "expected All")
  check(r.len() == 15, "expected 15 fields")
  check(r.field(0).get().kind() == mvkUnit, "field 0 unit")
  check(r.field(1).get().asBool() == true, "field 1 bool")
  check(r.field(2).get().asInt() == low(int64), "field 2 i64 min")
  check(r.field(3).get().asInt() == high(int64), "field 3 i64 max")
  check(r.field(4).get().asFloat() == 2.5, "field 4 float")
  check(r.field(5).get().asStr() == "nim", "field 5 string")
  check(r.field(6).get().len() == 2, "field 6 list len")
  check(r.field(6).get().at(0).get().asStr() == "a", "field 6[0]")
  check(r.field(6).get().at(1).get().asStr() == "b", "field 6[1]")
  check(r.field(6).get().at(2).isNone, "field 6[2] out of range")

  let e0 = r.field(7).get().mapEntry(0)
  let e1 = r.field(7).get().mapEntry(1)
  check(e0.key.kind == mkInt and e0.key.intKey == 1'i64 and e0.value.asStr() == "one", "int map 0")
  check(e1.key.kind == mkInt and e1.key.intKey == 7'i64 and e1.value.asStr() == "seven", "int map 1")

  let s0 = r.field(8).get().mapEntry(0)
  check(s0.key.kind == mkString and s0.key.strKey == "x" and s0.value.asInt() == 1'i64, "str map 0")

  check(r.field(9).get().typeName() == "Point", "nested Point")
  check(r.field(10).get().variantName() == "Circle", "Shape::Circle")
  check(r.field(10).get().field(0).get().asFloat() == 1.5, "Circle radius")
  check(r.field(11).get().variantName() == "Some" and r.field(11).get().field(0).get().asInt() == 3'i64, "Option Some")
  check(r.field(12).get().variantName() == "None", "Option None")
  check(r.field(13).get().variantName() == "Ok" and r.field(13).get().field(0).get().asInt() == 99'i64, "Result Ok")
  check(r.field(14).get().variantName() == "Err" and r.field(14).get().field(0).get().asStr() == "oops", "Result Err")

runTest("deferred host calls, stepped execution, provide_error, cancel") do ():
  let prog = compileModules([("host", HostIface), ("plugin", PluginSrc)], "plugin")
  var linker = newLinker()
  linker.deferExtern("host.lookup")
  linker.deferExtern("host.log")
  linker.deferExtern("host.fail")
  let inst = linker.instantiate(prog)
  var vm = newVm()

  let n = newInt(250)
  let lim = defaultLimits()
  let blocking = vm.call(inst, "spin", [n.view()], some(lim))

  vm.start(inst, "spin", [n.view()], some(lim))
  var slices = 0
  var doneFuel = 0'u64
  var doneMem = 0'u64
  var doneVal = 0'i64
  while true:
    inc slices
    let step = vm.resume(40'u64)
    if step.kind == mskYielded:
      continue
    check(step.kind == mskDone, "expected done")
    doneVal = step.value.view().asInt()
    doneFuel = step.stats.fuelUsed
    doneMem = step.stats.memPeak
    break
  check(slices > 5, "expected multiple slices")
  check(doneVal == 250'i64, "spin result mismatch")
  check(doneFuel == blocking.stats.fuelUsed, "sliced fuel mismatch")
  check(doneMem == blocking.stats.memPeak, "sliced memPeak mismatch")

  let a = newString("a")
  let b = newString("b")
  vm.start(inst, "sum", [a.view(), b.view()])
  var logs = 0
  var lookups = 0
  var sumVal = 0'i64
  while true:
    let step = vm.resume(1000'u64)
    case step.kind
    of mskYielded:
      continue
    of mskHostCall:
      if step.hostCall.name == "host.log":
        inc logs
        check(vm.provide(newUnit(), 0) == msOk, "provide unit")
      else:
        check(step.hostCall.name == "host.lookup", "unexpected host call")
        inc lookups
        let key = step.hostCall.args[0].view().asStr()
        check(vm.provide(newInt(if key == "a": 10'i64 else: 32'i64), 0) == msOk, "provide int")
    of mskDone:
      sumVal = step.value.view().asInt()
      break
  check(logs == 1 and lookups == 2 and sumVal == 42'i64, "deferred sum failed")

  # provideError causes HostError trap on next resume.
  vm.start(inst, "sum", [a.view(), b.view()])
  let s1 = vm.resume()
  check(s1.kind == mskHostCall, "expected hostCall")
  check(vm.provideError("log is full") == msErrTrap, "provideError must return msErrTrap")
  var gotHostErr = false
  try:
    discard vm.resume(1'u64)
  except MorrowError as e:
    gotHostErr = e.trap.isSome and
      e.trap.get().kind == mtkHostError and
      e.trap.get().message == "log is full"
  check(gotHostErr, "expected HostError trap")

  # Wrong reply type traps with HostTypeMismatch.
  vm.start(inst, "sum", [a.view(), b.view()])
  let s2 = vm.resume()
  check(s2.kind == mskHostCall, "expected hostCall")
  check(vm.provide(newBool(true), 0) == msErrTrap, "wrong reply type must return msErrTrap")
  var gotTypeMismatch = false
  try:
    discard vm.resume(1'u64)
  except MorrowError as e:
    gotTypeMismatch = e.trap.isSome and e.trap.get().kind == mtkHostTypeMismatch
  check(gotTypeMismatch, "expected HostTypeMismatch trap")

  # cancel abandons active run.
  vm.start(inst, "sum", [a.view(), b.view()])
  let s3 = vm.resume()
  check(s3.kind == mskHostCall, "expected hostCall")
  vm.cancel()
  var gotAfterCancel = false
  try:
    discard vm.pendingCall()
  except MorrowError as e:
    gotAfterCancel = (e.status == msErrInvalidArg)
  check(gotAfterCancel, "pendingCall after cancel must fail")

runTest("bound Nim closures without C callbacks") do ():
  let prog = compileModules([("host", HostIface), ("plugin", PluginSrc)], "plugin")
  var linker = newLinker()
  var calls = 0
  linker.bindHost("host.log", proc(args: openArray[ValueRef]): Value =
    inc calls
    newUnit()
  )
  linker.bindHost("host.lookup", proc(args: openArray[ValueRef]): Value =
    inc calls
    newInt(if args[0].asStr() == "a": 10'i64 else: 32'i64)
  )
  linker.bindHost("host.fail", proc(args: openArray[ValueRef]): Value =
    raise newException(HostCallError, args[0].asStr())
  )

  let inst = linker.instantiate(prog)
  var vm = newVm()
  let a = newString("a")
  let b = newString("b")
  let outcome = vm.call(inst, "sum", [a.view(), b.view()])
  check(outcome.value.view().asInt() == 42'i64, "bound sum must be 42")
  check(calls == 3, "expected 3 host calls")

  let msg = newString("disk on fire")
  var gotHostErr = false
  try:
    discard vm.call(inst, "explode", [msg.view()])
  except MorrowError as e:
    gotHostErr = e.trap.isSome and
      e.trap.get().kind == mtkHostError and
      e.trap.get().message == "disk on fire" and
      ("\"trap\":\"HostError\"" in e.trap.get().json)
  check(gotHostErr, "bound closure error must trap with HostError")

runTest("limits and traps (OutOfFuel, OutOfMemory, stats)") do ():
  let prog = compileModules([("host", HostIface), ("plugin", PluginSrc)], "plugin")
  var linker = newLinker()
  linker.deferExtern("host.lookup")
  linker.deferExtern("host.log")
  linker.deferExtern("host.fail")
  let inst = linker.instantiate(prog)
  var vm = newVm()

  let n = newInt(300)
  let lim = defaultLimits()
  let okSpin = vm.call(inst, "spin", [n.view()], some(lim))
  let exactFuel = okSpin.stats.fuelUsed
  check(exactFuel > 0'u64, "exactFuel must be positive")

  let tightFuel = Limits(fuel: exactFuel - 1'u64, memoryBytes: lim.memoryBytes, callDepth: lim.callDepth)
  var gotOOF = false
  try:
    discard vm.call(inst, "spin", [n.view()], some(tightFuel))
  except MorrowError as e:
    gotOOF = e.trap.isSome and
      e.trap.get().kind == mtkOutOfFuel and
      e.trap.get().stats.fuelUsed == exactFuel - 1'u64 and
      ("\"trap\":\"OutOfFuel\"" in e.trap.get().json)
  check(gotOOF, "expected OutOfFuel trap with exact fuelUsed")

  let okGrow = vm.call(inst, "grow", [n.view()], some(lim))
  check(okGrow.value.view().len() == 300, "grow length must be 300")
  let peakMem = okGrow.stats.memPeak
  check(peakMem > 0'u64, "memPeak must be positive")

  let tightMem = Limits(fuel: lim.fuel, memoryBytes: peakMem - 1'u64, callDepth: lim.callDepth)
  var gotOOM = false
  try:
    discard vm.call(inst, "grow", [n.view()], some(tightMem))
  except MorrowError as e:
    gotOOM = e.trap.isSome and e.trap.get().kind == mtkOutOfMemory
  check(gotOOM, "expected OutOfMemory trap")

runTest("flight recorder set_recording, take_transcript_json, replay_json") do ():
  let prog = compileModules([("host", HostIface), ("plugin", PluginSrc)], "plugin")
  var linker = newLinker()
  linker.bindHost("host.log", proc(args: openArray[ValueRef]): Value = newUnit())
  linker.bindHost("host.lookup", proc(args: openArray[ValueRef]): Value =
    newInt(if args[0].asStr() == "a": 10'i64 else: 32'i64)
  )
  linker.bindHost("host.fail", proc(args: openArray[ValueRef]): Value = newInt(0))
  let inst = linker.instantiate(prog)
  var vm = newVm()

  var gotEmpty = false
  try:
    discard vm.takeTranscriptJson()
  except MorrowError as e:
    gotEmpty = (e.status == msErrNotFound)
  check(gotEmpty, "takeTranscriptJson before recording must fail with msErrNotFound")

  vm.setRecording(true)
  let a = newString("a")
  let b = newString("b")
  let outcome = vm.call(inst, "sum", [a.view(), b.view()])
  check(outcome.value.view().asInt() == 42'i64, "recorded call must return 42")

  let transcript = vm.takeTranscriptJson()
  check("\"export\":\"sum\"" in transcript, "transcript must record export sum")

  var gotTaken = false
  try:
    discard vm.takeTranscriptJson()
  except MorrowError as e:
    gotTaken = (e.status == msErrNotFound)
  check(gotTaken, "second takeTranscriptJson must fail with msErrNotFound")

  let report = prog.replayJson(transcript)
  check("\"ok\":true" in report, "replay report must report ok:true")
  check("\"export\":\"sum\"" in report, "replay report must include export sum")

  var gotBadTranscript = false
  try:
    discard prog.replayJson("not json")
  except MorrowError as e:
    gotBadTranscript = (e.status == msErrInvalidArg) and (e.msg.len > 0)
  check(gotBadTranscript, "invalid transcript must fail with msErrInvalidArg")

echo "Nim smoke tests: ", passed, " passed, ", failed, " failed"
if failed != 0:
  quit(1)
