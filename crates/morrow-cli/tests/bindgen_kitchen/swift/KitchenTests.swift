import XCTest
import Morrow
import Kitchen

private let iface = try! String(contentsOfFile: ProcessInfo.processInfo.environment["KITCHEN_IFACE"]!, encoding: .utf8)
private let pluginSource = try! String(contentsOfFile: ProcessInfo.processInfo.environment["KITCHEN_PLUGIN"]!, encoding: .utf8)

private func load(_ plugin: String) throws -> Program {
    let sources = try SourceSet()
    try sources.add("kitchen", iface)
    try sources.add("plugin", plugin)
    return try sources.compile(root: "plugin")
}

private func item(_ cls: String = "k") -> Item {
    Item(class: cls, func: 3, default: true, def: 2.5, var: ["a"], this: ["x": 1], interface: .some(nil),
         package: nil, from: [2: 0.5], switch: MorrowUnit(), none: -1, error: "e", chan: false, with: Int64.min)
}

private final class Host: KitchenHost {
    var logs: [String] = []
    func lookup(key: String, limit: Int64) throws -> MorrowResult<Item, String> {
        key == "missing" ? .err("no such key") : .ok(item("k"))
    }
    func log(message: String) throws { logs.append(message) }
    func nested(value: Int64??) throws -> MorrowUnit? {
        if case .some(.none) = value { return MorrowUnit() }
        return nil
    }
    func scores() throws -> [String: Int64] { ["b": 2, "a": 1] }
    func paint(color: Color, shape: Shape) throws -> [Color] {
        if case .rect = shape { throw MorrowError.host("no rectangles") }
        return [color, .red]
    }
}

private struct AsyncHost: KitchenAsyncHost {
    func lookup(key: String, limit: Int64) async throws -> MorrowResult<Item, String> {
        await Task.yield()
        return .ok(item(key))
    }
    func log(message: String) async throws {}
    func nested(value: Int64??) async throws -> MorrowUnit? { nil }
    func scores() async throws -> [String: Int64] { [:] }
    func paint(color: Color, shape: Shape) async throws -> [Color] { [color] }
}

final class KitchenTests: XCTestCase {
    func testBlocking() throws {
        let program = try load(pluginSource)
        let host = Host()
        let instance = try KitchenBindings.instantiate(program, host: host)
        let vm = try Vm()
        let result = try KitchenBindings.run(vm, instance, input: item(), shape: .tagged(item(), ["t"]))
        guard case let .ok(report) = result else { return XCTFail("expected Ok") }
        XCTAssertEqual(report.color, .blue)
        XCTAssertEqual(report.big, Int64.max)
        XCTAssertEqual(report.maybe, .some(nil))
        XCTAssertEqual(report.unitOpt, MorrowUnit())
        XCTAssertEqual(report.nested, [["a": 1, "b": nil]])
        XCTAssertEqual(report.nested.first?.count, 2)
        XCTAssertEqual(report.outcome, .ok(item("k")))
        XCTAssertEqual(report.shape, .tagged(item(), ["t"]))
        XCTAssertEqual(host.logs, ["run"])
        for value: Int64?? in [nil, .some(nil), .some(7)] {
            XCTAssertEqual(try KitchenBindings.echo(vm, instance, value: value, color: .green), value)
        }
        XCTAssertEqual(try KitchenBindings.biggest(vm, instance), Int64.min)
        try KitchenBindings.touch(vm, instance, flag: MorrowUnit(), maybe: MorrowUnit())
        let missing = try KitchenBindings.run(vm, instance, input: item("missing"), shape: .empty)
        guard case let .ok(missingReport) = missing else { return XCTFail("expected Ok") }
        XCTAssertEqual(missingReport.outcome, .err("no such key"))
        XCTAssertThrowsError(try KitchenBindings.run(vm, instance, input: item(), shape: .rect(1, 2))) { error in
            guard case let MorrowError.trap(info) = error else { return XCTFail("expected trap, got \(error)") }
            XCTAssertEqual(info.kind, .hostError)
        }
    }

    func testAsync() async throws {
        let program = try load(pluginSource)
        let instance = try KitchenBindings.instantiate(program, asyncHost: AsyncHost())
        let vm = try Vm()
        let result = try await KitchenBindings.runAsync(vm, instance, input: item("a"), shape: .rect(1, 2))
        guard case let .ok(report) = result else { return XCTFail("expected Ok") }
        XCTAssertEqual(report.shape, .rect(1, 2))
        XCTAssertEqual(report.outcome, .ok(item("a")))
    }

    func testStepped() throws {
        let program = try load(pluginSource)
        let instance = try KitchenBindings.instantiateDeferred(program)
        let vm = try Vm()
        try KitchenBindings.startRun(vm, instance, input: item("s"), shape: .circle(1.5))
        var names: [String] = []
        loop: while true {
            switch try vm.resume() {
            case .yielded:
                continue
            case let .done(value, _):
                let result = try KitchenBindings.decodeRunReturn(value)
                guard case let .ok(report) = result else { return XCTFail("expected Ok") }
                XCTAssertEqual(report.outcome, .ok(item("s")))
                break loop
            case let .hostCall(call):
                names.append(call.name)
                switch try KitchenBindings.decodePendingCall(call) {
                case let .lookup(key, _):
                    try KitchenBindings.provideLookup(vm, .ok(item(key)))
                case .log:
                    try KitchenBindings.provideLog(vm)
                case .nested:
                    try KitchenBindings.provideNested(vm, nil)
                case .scores:
                    try KitchenBindings.provideScores(vm, [:])
                case let .paint(color, _):
                    try KitchenBindings.providePaint(vm, [color])
                }
            }
        }
        XCTAssertEqual(names.count, 5)
    }

    func testVerifyRejectsMismatch() throws {
        let program = try load("import kitchen\npub const VERSION: Int = 1\npub fn run(input: kitchen.Item, shape: kitchen.Shape) -> Int { 1 }\n")
        XCTAssertThrowsError(try KitchenBindings.verify(program)) { error in
            XCTAssertEqual((error as? MorrowError)?.statusCode, .link)
        }
        XCTAssertEqual(KitchenBindings.CONTRACT_SHA256.count, 64)
    }
}
