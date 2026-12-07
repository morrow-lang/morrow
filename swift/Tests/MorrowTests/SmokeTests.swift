import XCTest

@testable import Morrow

private let hostIface = """
    pub extern fn lookup(key: String) -> Int
    pub extern fn log(msg: String) -> Unit
    pub extern fn fail(msg: String) -> Int

    """

private let plugin = """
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

private let valuesSource = """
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

    pub fn echo(a: All) -> All {
        a
    }

    pub fn echo_unit(u: Unit) -> Unit {
        u
    }

    pub fn echo_opt(o: Option<Unit>) -> Option<Unit> {
        o
    }

    """

private func compile(_ modules: [(String, String)], root: String) throws -> Program {
    let sources = try SourceSet()
    for (name, text) in modules {
        try sources.add(name, text)
    }
    return try sources.compile(root: root)
}

private func compilePlugin() throws -> Program {
    try compile([("host", hostIface), ("plugin", plugin)], root: "plugin")
}

private func deferringLinker() throws -> Linker {
    let linker = try Linker()
    for name in ["host.lookup", "host.log", "host.fail"] {
        try linker.deferExtern(name)
    }
    return linker
}

private func status(of body: () throws -> Void) -> Status? {
    do {
        try body()
        return nil
    } catch let error as MorrowError {
        return error.statusCode
    } catch {
        return .internalError
    }
}

private func trap(of body: () throws -> Void) -> TrapInfo? {
    do {
        try body()
    } catch let MorrowError.trap(info) {
        return info
    } catch {}
    return nil
}

/// Records host calls from @Sendable async closures.
private actor CallLog {
    var entries: [String] = []

    func append(_ entry: String) {
        entries.append(entry)
    }
}

/// Mutable state for synchronous (non-Sendable) host closures.
private final class Box<T> {
    var value: T

    init(_ value: T) {
        self.value = value
    }
}

final class SmokeTests: XCTestCase {
    func testAbiVersion() {
        XCTAssertEqual(abiVersion(), 1)
        XCTAssertEqual(expectedAbiVersion, 1)
    }

    func testCompileDiagnostics() throws {
        let sources = try SourceSet()
        try sources.add("main", "pub fn main() -> Int {\n    false\n}\n")
        XCTAssertEqual(status { try sources.add("bad", utf8Bytes: [0xFF]) }, .utf8)
        do {
            _ = try sources.compile(root: "main")
            XCTFail("expected a compile error")
        } catch let MorrowError.compile(json) {
            XCTAssertTrue(json.contains("\"ok\":false"))
            XCTAssertTrue(json.contains("\"line\":2"))
        }
    }

    func testBytecodeRoundtrip() throws {
        let image = try compile([("main", "pub fn main() -> Int {\n    6 * 7\n}\n")], root: "main").encode()
        XCTAssertFalse(image.isEmpty)
        XCTAssertEqual(status { _ = try Program.load(Array(image.prefix(image.count / 2))) }, .badBytecode)

        let reloaded = try Program.load(image)
        XCTAssertGreaterThan(reloaded.logicalSize, 0)
        XCTAssertEqual(try reloaded.encode(), image)
        let instance = try Linker().instantiate(reloaded)
        let vm = try Vm()
        XCTAssertEqual(try vm.call(instance, "main").value, .int(42))
        XCTAssertEqual(status { _ = try vm.call(instance, "missing") }, .notFound)
    }

    func testValueRoundtrip() throws {
        let program = try compile([("main", valuesSource)], root: "main")
        let instance = try Linker().instantiate(program)
        let vm = try Vm()

        XCTAssertEqual(status { _ = try Value.float(.infinity).canonical() }, .nonFinite)
        XCTAssertEqual(status { _ = try Value.float(.nan).canonical() }, .nonFinite)
        XCTAssertEqual(
            status { _ = try Value.map([(.int(1), .unit), (.string("x"), .unit)]).canonical() }, .type)

        let all = Value.record(typeName: "All", fields: [
            .unit,
            .bool(true),
            .int(-9),
            .float(2.5),
            .string("swift ✓"),
            .list([.string("a"), .string("b")]),
            .map([(.int(7), .string("seven")), (.int(1), .string("one"))]),
            .map([(.string("x"), .int(1))]),
            .record(typeName: "Point", fields: [.int(1), .float(0.5)]),
            .variant(typeName: "Shape", variantName: "Circle", fields: [.float(1.5)]),
            .some(.int(3)),
            .none,
            .err(.string("nope")),
        ])
        let expected = "All((), true, -9, 2.5, \"swift ✓\", [\"a\", \"b\"], [1: \"one\", 7: \"seven\"], "
            + "[\"x\": 1], Point(1, 0.5), Shape::Circle(1.5), Some(3), None, Err(\"nope\"))"
        XCTAssertEqual(try all.canonical(), expected)

        let result = try vm.call(instance, "echo", [all]).value
        XCTAssertEqual(try result.canonical(), expected)
        guard case let .record(typeName, fields) = result else {
            return XCTFail("expected a record, got \(result)")
        }
        XCTAssertEqual(typeName, "All")
        XCTAssertEqual(fields.count, 13)
        XCTAssertEqual(fields[0], .unit)
        XCTAssertEqual(fields[1], .bool(true))
        XCTAssertEqual(fields[2], .int(-9))
        XCTAssertEqual(fields[3], .float(2.5))
        XCTAssertEqual(fields[4], .string("swift ✓"))
        XCTAssertEqual(fields[5], .list([.string("a"), .string("b")]))
        // Map entries come back sorted by key.
        XCTAssertEqual(fields[6], .map([(.int(1), .string("one")), (.int(7), .string("seven"))]))
        XCTAssertNotEqual(fields[6], .map([(.int(7), .string("seven")), (.int(1), .string("one"))]))
        XCTAssertEqual(fields[7], .map([(.string("x"), .int(1))]))
        XCTAssertEqual(fields[8], .record(typeName: "Point", fields: [.int(1), .float(0.5)]))
        XCTAssertEqual(fields[9], .variant(typeName: "Shape", variantName: "Circle", fields: [.float(1.5)]))
        XCTAssertEqual(fields[10], .some(.int(3)))
        XCTAssertEqual(fields[11], .none)
        XCTAssertEqual(fields[12], .err(.string("nope")))
        XCTAssertEqual(Value.ok(.int(1)), .variant(typeName: "Result", variantName: "Ok", fields: [.int(1)]))
    }

    func testUnitIsNotOptionNone() throws {
        let program = try compile([("main", valuesSource)], root: "main")
        let instance = try Linker().instantiate(program)
        let vm = try Vm()
        XCTAssertEqual(try vm.call(instance, "echo_unit", [.unit]).value, .unit)
        XCTAssertEqual(try vm.call(instance, "echo_opt", [.none]).value, .none)
        XCTAssertEqual(try vm.call(instance, "echo_opt", [.some(.unit)]).value, .some(.unit))
        XCTAssertNotEqual(Value.unit, Value.none)
        XCTAssertEqual(trap { _ = try vm.call(instance, "echo_opt", [.unit]) }?.kind, .hostTypeMismatch)
    }

    func testDeferredHostCalls() throws {
        let program = try compilePlugin()
        XCTAssertEqual(status { _ = try Linker().instantiate(program) }, .link)

        let lookups = Box<[String]>([])
        let logged = Box<[String]>([])
        let linker = try Linker()
        try linker.bind("host.lookup") { args in
            guard case let .string(key) = args[0] else { throw MorrowError.host("bad key") }
            lookups.value.append(key)
            return .int(key == "a" ? 10 : 32)
        }
        try linker.bind("host.log") { args in
            if case let .string(msg) = args[0] {
                logged.value.append(msg)
            }
            return .unit
        }
        try linker.bind("host.fail") { args in
            guard case let .string(msg) = args[0] else { return .int(0) }
            throw MorrowError.host(msg)
        }
        XCTAssertEqual(status { try linker.bind("host.fail") { _ in .int(0) } }, .link)

        let instance = try linker.instantiate(program)
        let vm = try Vm()
        let outcome = try vm.call(instance, "sum", [.string("a"), .string("b")])
        XCTAssertEqual(outcome.value, .int(42))
        XCTAssertGreaterThan(outcome.stats.fuelUsed, 0)
        XCTAssertEqual(lookups.value, ["a", "b"])
        XCTAssertEqual(logged.value, ["a"])

        // A host error becomes a HostError trap.
        let failed = trap { _ = try vm.call(instance, "explode", [.string("disk on fire")]) }
        XCTAssertEqual(failed?.kind, .hostError)
        XCTAssertEqual(failed?.message, "disk on fire")
        XCTAssertTrue(failed?.json.contains("\"trap\":\"HostError\"") ?? false)

        // The VM is reusable after a trap.
        XCTAssertEqual(try vm.call(instance, "sum", [.string("a"), .string("b")]).value, .int(42))

        // Per-call overrides answer raw deferred externs.
        let raw = try deferringLinker().instantiate(program)
        let overridden = try vm.call(raw, "sum", [.string("a"), .string("b")], hosts: [
            "host.log": { _ in .unit },
            "host.lookup": { _ in .int(5) },
        ])
        XCTAssertEqual(overridden.value, .int(10))
        let unbound = trap { _ = try vm.call(raw, "explode", [.string("x")]) }
        XCTAssertEqual(unbound?.kind, .hostError)
        XCTAssertEqual(unbound?.message, "no host function bound for host.fail")
    }

    func testWrongReplyAndUnexpectedErrors() throws {
        struct Boom: Error {}
        let program = try compilePlugin()
        let linker = try Linker()
        try linker.bind("host.lookup") { _ in .bool(true) }
        try linker.bind("host.log") { _ in .unit }
        try linker.bind("host.fail") { _ in throw Boom() }
        let instance = try linker.instantiate(program)
        let vm = try Vm()

        XCTAssertEqual(trap { _ = try vm.call(instance, "sum", [.string("a"), .string("b")]) }?.kind, .hostTypeMismatch)

        // A non-host error cancels the run and propagates.
        XCTAssertThrowsError(try vm.call(instance, "explode", [.string("x")])) { error in
            XCTAssertTrue(error is Boom)
        }
        XCTAssertEqual(status { _ = try vm.resume(sliceFuel: 1) }, .invalidArgument)
        XCTAssertEqual(try vm.call(instance, "spin", [.int(3)]).value, .int(3))

        // An async host function needs callAsync.
        let asyncLinker = try Linker()
        try asyncLinker.bindAsync("host.lookup") { _ in .int(1) }
        try asyncLinker.bind("host.log") { _ in .unit }
        try asyncLinker.deferExtern("host.fail")
        let asyncInstance = try asyncLinker.instantiate(program)
        XCTAssertEqual(status { _ = try vm.call(asyncInstance, "sum", [.string("a"), .string("b")]) }, .invalidArgument)
    }

    func testAsyncHostCalls() async throws {
        let program = try compilePlugin()
        let log = CallLog()
        let linker = try Linker()
        try linker.bindAsync("host.lookup") { args in
            await Task.yield()
            guard case let .string(key) = args[0] else { throw MorrowError.host("bad key") }
            await log.append("lookup:\(key)")
            return .int(key == "a" ? 10 : 32)
        }
        try linker.bindAsync("host.log") { args in
            if case let .string(msg) = args[0] {
                await log.append("log:\(msg)")
            }
            return .unit
        }
        try linker.bindAsync("host.fail") { args in
            await Task.yield()
            guard case let .string(msg) = args[0] else { return .int(0) }
            throw MorrowError.host(msg)
        }
        let instance = try linker.instantiate(program)
        let vm = try Vm()

        let outcome = try await vm.callAsync(instance, "sum", [.string("a"), .string("b")])
        XCTAssertEqual(outcome.value, .int(42))
        let entries = await log.entries
        XCTAssertEqual(entries, ["log:a", "lookup:a", "lookup:b"])

        do {
            _ = try await vm.callAsync(instance, "explode", [.string("async fire")])
            XCTFail("expected a trap")
        } catch let MorrowError.trap(info) {
            XCTAssertEqual(info.kind, .hostError)
            XCTAssertEqual(info.message, "async fire")
        }

        let blocking = try vm.call(instance, "spin", [.int(200)])
        let sliced = try await vm.callAsync(instance, "spin", [.int(200)], sliceFuel: 25)
        XCTAssertEqual(sliced, blocking)
    }

    func testAsyncCancellationCancelsRun() async throws {
        // Handles are not Sendable, so the task creates its own.
        let task = Task { () async throws -> (cancelled: Bool, after: Status?) in
            let instance = try deferringLinker().instantiate(try compilePlugin())
            let vm = try Vm()
            var cancelled = false
            do {
                _ = try await vm.callAsync(
                    instance, "spin", [.int(1_000_000)], limits: Limits(fuel: 50_000_000), sliceFuel: 10)
            } catch is CancellationError {
                cancelled = true
            }
            return (cancelled, status { _ = try vm.resume(sliceFuel: 1) })
        }
        task.cancel()
        let result = try await task.value
        XCTAssertTrue(result.cancelled)
        XCTAssertEqual(result.after, .invalidArgument)
    }

    func testRawSteppedApi() throws {
        let program = try compilePlugin()
        var instance: Instance? = try deferringLinker().instantiate(program)
        let vm = try Vm()
        let args: [Value] = [.string("a"), .string("b")]

        try vm.start(instance!, "sum", args)
        XCTAssertEqual(status { try vm.start(instance!, "sum", args) }, .reentrant)
        // The run keeps its own reference to the instance.
        instance = nil

        var calls: [HostCall] = []
        var result: Value?
        while result == nil {
            switch try vm.resume(sliceFuel: 1000) {
            case let .done(value, _):
                result = value
            case .yielded:
                continue
            case let .hostCall(call):
                calls.append(call)
                if call.name == "host.log" {
                    XCTAssertTrue(try vm.provide(.unit))
                } else {
                    XCTAssertEqual(status { _ = try vm.resume(sliceFuel: 1) }, .invalidArgument)
                    XCTAssertTrue(try vm.provide(.int(call.args == [.string("a")] ? 10 : 32)))
                }
            }
        }
        XCTAssertEqual(result, .int(42))
        XCTAssertEqual(calls, [
            HostCall(name: "host.log", args: [.string("a")]),
            HostCall(name: "host.lookup", args: [.string("a")]),
            HostCall(name: "host.lookup", args: [.string("b")]),
        ])

        let again = try deferringLinker().instantiate(program)
        try vm.start(again, "sum", args)
        guard case .hostCall = try vm.resume() else { return XCTFail("expected a host call") }
        XCTAssertFalse(try vm.provideError("log is full"))
        let failed = trap { _ = try vm.resume(sliceFuel: 1) }
        XCTAssertEqual(failed?.kind, .hostError)
        XCTAssertEqual(failed?.message, "log is full")

        try vm.start(again, "sum", args)
        guard case .hostCall = try vm.resume() else { return XCTFail("expected a host call") }
        XCTAssertFalse(try vm.provide(.bool(true)))
        XCTAssertEqual(trap { _ = try vm.resume(sliceFuel: 1) }?.kind, .hostTypeMismatch)

        try vm.start(again, "sum", args)
        guard case .hostCall = try vm.resume() else { return XCTFail("expected a host call") }
        XCTAssertEqual(try vm.pendingCall().name, "host.log")
        vm.cancel()
        XCTAssertEqual(status { _ = try vm.pendingCall() }, .invalidArgument)
    }

    func testSlicingParityAndCancel() throws {
        let program = try compilePlugin()
        let instance = try deferringLinker().instantiate(program)
        let vm = try Vm()
        let limits = Limits()
        let blocking = try vm.call(instance, "spin", [.int(250)], limits: limits)

        try vm.start(instance, "spin", [.int(250)], limits: limits)
        var slices = 0
        var done: (Value, Stats)?
        while done == nil {
            slices += 1
            switch try vm.resume(sliceFuel: 40) {
            case let .done(value, stats):
                done = (value, stats)
            case .yielded:
                continue
            case .hostCall:
                return XCTFail("unexpected host call")
            }
        }
        XCTAssertGreaterThan(slices, 5)
        XCTAssertEqual(done?.0, .int(250))
        XCTAssertEqual(done?.1, blocking.stats)
        XCTAssertEqual(try vm.call(instance, "spin", [.int(250)], limits: limits, sliceFuel: 40), blocking)

        try vm.start(instance, "spin", [.int(250)])
        XCTAssertEqual(try vm.resume(sliceFuel: 5), .yielded)
        vm.cancel()
        XCTAssertEqual(status { _ = try vm.resume(sliceFuel: 5) }, .invalidArgument)
        XCTAssertEqual(try vm.call(instance, "spin", [.int(250)]).value, .int(250))
    }

    func testOutOfFuelAndMemory() throws {
        let program = try compilePlugin()
        let instance = try deferringLinker().instantiate(program)
        let vm = try Vm()

        let ok = try vm.call(instance, "spin", [.int(300)], limits: Limits())
        let fuel = trap {
            _ = try vm.call(instance, "spin", [.int(300)], limits: Limits(fuel: ok.stats.fuelUsed - 1))
        }
        XCTAssertEqual(fuel?.kind, .outOfFuel)
        XCTAssertEqual(fuel?.stats.fuelUsed, ok.stats.fuelUsed - 1)
        XCTAssertTrue(fuel?.json.contains("\"trap\":\"OutOfFuel\"") ?? false)

        let grown = try vm.call(instance, "grow", [.int(300)], limits: Limits())
        XCTAssertEqual(grown.value, .list((0..<300).map { .int(Int64($0)) }))
        let mem = trap {
            _ = try vm.call(instance, "grow", [.int(300)], limits: Limits(memoryBytes: grown.stats.memPeak - 1))
        }
        XCTAssertEqual(mem?.kind, .outOfMemory)
    }

    func testSchemaAndReaches() throws {
        let program = try compilePlugin()
        XCTAssertEqual(try program.exportReachesJson("sum"), "[\"host.log\",\"host.lookup\"]")
        XCTAssertEqual(try program.exportReachesJson("spin"), "[]")
        XCTAssertEqual(status { _ = try program.exportReachesJson("missing") }, .notFound)

        let schema = try program.schemaJson()
        XCTAssertTrue(schema.contains("\"schema_version\":1"))
        XCTAssertTrue(schema.contains("{\"name\":\"host.lookup\",\"params\":[\"String\"],\"returns\":\"Int\"}"))
        XCTAssertTrue(schema.contains("\"may_call\":[\"host.log\",\"host.lookup\"],\"name\":\"sum\""))
    }
}
