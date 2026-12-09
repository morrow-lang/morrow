// Swift binding for Morrow through its C99 ABI (c/include/morrow.h, ABI version 1).
//
// Host functions stay in Swift. `Linker.bind` and `Linker.bindAsync` store the
// closure and declare the extern deferred; `Vm.call` and `Vm.callAsync` drive
// the stepped ABI (start, resume, pending call, provide) and answer each
// deferred call with the bound closure. No C function pointer is ever handed to
// the library.
//
// Handles are not thread-safe. Use one `Vm` per thread or task.

import CMorrow

// MARK: - ABI

/// The ABI version this binding was written against.
public let expectedAbiVersion: UInt32 = 1

/// The ABI version of the linked library.
public func abiVersion() -> UInt32 { morrow_abi_version() }

private let abiCheck: Result<Void, MorrowError> = {
    let found = morrow_abi_version()
    return found == expectedAbiVersion
        ? .success(())
        : .failure(.abiMismatch(expected: expectedAbiVersion, found: found))
}()

// MARK: - Errors

/// `morrow_status`.
public enum Status: UInt32, Sendable, Equatable {
    case ok = 0
    case invalidArgument = 1
    case compile = 2
    case link = 3
    case trap = 4
    case type = 5
    case notFound = 6
    case reentrant = 7
    case badBytecode = 8
    case utf8 = 9
    case nonFinite = 10
    case badState = 11
    case internalError = 255

    init(_ status: morrow_status) {
        self = Status(rawValue: UInt32(status.rawValue)) ?? .internalError
    }
}

/// `morrow_trap_kind`.
public enum TrapKind: UInt32, Sendable, Equatable {
    case none = 0
    case outOfFuel = 1
    case outOfMemory = 2
    case callDepthExceeded = 3
    case integerOverflow = 4
    case divisionByZero = 5
    case floatNotFinite = 6
    case indexOutOfBounds = 7
    case keyNotFound = 8
    case hostError = 9
    case hostTypeMismatch = 10
    case badBytecode = 11
    case assertionFailed = 12
}

/// Deterministic resource counters of one run.
public struct Stats: Sendable, Equatable {
    public var fuelUsed: UInt64
    public var memPeak: UInt64

    public init(fuelUsed: UInt64 = 0, memPeak: UInt64 = 0) {
        self.fuelUsed = fuelUsed
        self.memPeak = memPeak
    }

    init(_ s: morrow_stats) {
        self.init(fuelUsed: s.fuel_used, memPeak: s.mem_peak)
    }
}

/// Per-run resource budgets. The defaults match the library defaults.
public struct Limits: Sendable, Equatable {
    public var fuel: UInt64
    public var memoryBytes: UInt64
    public var callDepth: UInt32

    public init(fuel: UInt64 = 100_000, memoryBytes: UInt64 = 1024 * 1024, callDepth: UInt32 = 64) {
        self.fuel = fuel
        self.memoryBytes = memoryBytes
        self.callDepth = callDepth
    }
}

/// A runtime trap. The run has ended and the VM is idle again.
public struct TrapInfo: Sendable, Equatable {
    public var kind: TrapKind
    public var message: String
    public var json: String
    public var stats: Stats
}

public enum MorrowError: Error, Sendable, Equatable {
    /// A C call failed with `status`; the string names the operation.
    case status(Status, String)
    /// Compilation failed; the diagnostics are JSON.
    case compile(diagnosticsJson: String)
    /// A run trapped.
    case trap(TrapInfo)
    /// Throw this from a host function to fail its call with a HostError trap.
    /// Any other error cancels the run and propagates unchanged.
    case host(String)
    /// The linked library has an incompatible ABI version.
    case abiMismatch(expected: UInt32, found: UInt32)

    /// The C status this error corresponds to.
    public var statusCode: Status {
        switch self {
        case let .status(status, _): return status
        case .compile: return .compile
        case .trap, .host: return .trap
        case .abiMismatch: return .internalError
        }
    }
}

@inline(__always)
func check(_ status: morrow_status, _ context: @autoclosure () -> String) throws {
    if status != MORROW_OK {
        throw MorrowError.status(Status(status), context())
    }
}

@inline(__always)
func nonNull(_ p: OpaquePointer?, _ context: String) throws -> OpaquePointer {
    guard let p else { throw MorrowError.status(.internalError, "\(context): allocation failed") }
    return p
}

// MARK: - Strings and buffers

/// Borrows `text` as a `morrow_str` for the duration of `body`.
func withMorrowStr<R>(_ text: String, _ body: (morrow_str) throws -> R) rethrows -> R {
    var copy = text
    return try copy.withUTF8 { buf in
        let ptr = buf.baseAddress.map { UnsafeRawPointer($0).assumingMemoryBound(to: CChar.self) }
        return try body(morrow_str(ptr: ptr, len: buf.count))
    }
}

/// Borrows raw bytes as a `morrow_str` for the duration of `body`.
func withMorrowStr<R>(bytes: [UInt8], _ body: (morrow_str) throws -> R) rethrows -> R {
    try bytes.withUnsafeBufferPointer { buf in
        let ptr = buf.baseAddress.map { UnsafeRawPointer($0).assumingMemoryBound(to: CChar.self) }
        return try body(morrow_str(ptr: ptr, len: buf.count))
    }
}

/// Copies a borrowed `morrow_str` into a Swift string.
func swiftString(_ s: morrow_str) -> String {
    guard let ptr = s.ptr, s.len > 0 else { return "" }
    return String(decoding: UnsafeRawBufferPointer(start: ptr, count: s.len), as: UTF8.self)
}

/// Copies an owned `morrow_buffer` and frees it.
func takeBuffer(_ buf: OpaquePointer?) -> [UInt8] {
    guard let buf else { return [] }
    defer { morrow_buffer_free(buf) }
    let bytes = morrow_buffer_bytes(buf)
    guard let ptr = bytes.ptr, bytes.len > 0 else { return [] }
    return Array(UnsafeBufferPointer(start: ptr, count: bytes.len))
}

func takeBufferString(_ buf: OpaquePointer?) -> String {
    String(decoding: takeBuffer(buf), as: UTF8.self)
}

/// Copies a trap and frees the C handle.
func takeTrap(_ trap: OpaquePointer) -> TrapInfo {
    defer { morrow_trap_free(trap) }
    return TrapInfo(
        kind: TrapKind(rawValue: UInt32(morrow_trap_kind_get(trap).rawValue)) ?? .none,
        message: swiftString(morrow_trap_message(trap)),
        json: swiftString(morrow_trap_json(trap)),
        stats: Stats(morrow_trap_stats(trap))
    )
}

func withLimits<R>(_ limits: Limits?, _ body: (UnsafePointer<morrow_limits>?) throws -> R) rethrows -> R {
    guard let limits else { return try body(nil) }
    var c = morrow_limits(fuel: limits.fuel, memory_bytes: limits.memoryBytes, call_depth: limits.callDepth)
    return try withUnsafePointer(to: &c) { try body($0) }
}

// MARK: - Values

/// An `Int` or `String` map key.
public enum MapKey: Hashable, Sendable {
    case int(Int64)
    case string(String)
}

/// A Morrow value as a Swift value tree.
public enum Value: Equatable, Sendable {
    case unit
    case bool(Bool)
    case int(Int64)
    case float(Double)
    case string(String)
    case list([Value])
    /// Entries sorted by key; all keys have the same kind.
    case map([(MapKey, Value)])
    /// `typeName` is `"Point"` for a root-module type or `"module.Point"`.
    case record(typeName: String, fields: [Value])
    case variant(typeName: String, variantName: String, fields: [Value])

    public static func some(_ value: Value) -> Value {
        .variant(typeName: "Option", variantName: "Some", fields: [value])
    }

    public static var none: Value {
        .variant(typeName: "Option", variantName: "None", fields: [])
    }

    public static func ok(_ value: Value) -> Value {
        .variant(typeName: "Result", variantName: "Ok", fields: [value])
    }

    public static func err(_ value: Value) -> Value {
        .variant(typeName: "Result", variantName: "Err", fields: [value])
    }

    public static func == (lhs: Value, rhs: Value) -> Bool {
        switch (lhs, rhs) {
        case (.unit, .unit):
            return true
        case let (.bool(a), .bool(b)):
            return a == b
        case let (.int(a), .int(b)):
            return a == b
        case let (.float(a), .float(b)):
            return a == b
        case let (.string(a), .string(b)):
            return a == b
        case let (.list(a), .list(b)):
            return a == b
        case let (.map(a), .map(b)):
            guard a.count == b.count else { return false }
            for index in a.indices where a[index].0 != b[index].0 || a[index].1 != b[index].1 {
                return false
            }
            return true
        case let (.record(t1, f1), .record(t2, f2)):
            return t1 == t2 && f1 == f2
        case let (.variant(t1, v1, f1), .variant(t2, v2, f2)):
            return t1 == t2 && v1 == v2 && f1 == f2
        default:
            return false
        }
    }

    /// Morrow's canonical printable form, for example `Point(1, 0.5)`.
    public func canonical() throws -> String {
        let p = try makeC()
        defer { morrow_value_free(p) }
        var buf: OpaquePointer?
        try check(morrow_value_format_canonical(p, &buf), "format canonical")
        return takeBufferString(buf)
    }

    /// Builds a new owned `morrow_value*`. Containers consume their elements,
    /// also on failure.
    func makeC() throws -> OpaquePointer {
        switch self {
        case .unit:
            return try nonNull(morrow_value_unit(), "unit")
        case let .bool(b):
            return try nonNull(morrow_value_bool(b), "bool")
        case let .int(n):
            return try nonNull(morrow_value_int(n), "int")
        case let .float(f):
            var out: OpaquePointer?
            try check(morrow_value_float(f, &out), "float")
            return try nonNull(out, "float")
        case let .string(s):
            var out: OpaquePointer?
            let status = withMorrowStr(s) { morrow_value_string($0, &out) }
            try check(status, "string")
            return try nonNull(out, "string")
        case let .list(items):
            let list = try nonNull(morrow_value_list_new(), "list")
            do {
                for item in items {
                    let elem = try item.makeC()
                    try check(morrow_value_list_push(list, elem), "list push")
                }
            } catch {
                morrow_value_free(list)
                throw error
            }
            return list
        case let .map(entries):
            let map = try nonNull(morrow_value_map_new(), "map")
            do {
                for (key, value) in entries {
                    let elem = try value.makeC()
                    switch key {
                    case let .int(k):
                        try check(morrow_value_map_insert_int(map, k, elem), "map insert")
                    case let .string(k):
                        let status = withMorrowStr(k) { morrow_value_map_insert_str(map, $0, elem) }
                        try check(status, "map insert")
                    }
                }
            } catch {
                morrow_value_free(map)
                throw error
            }
            return map
        case let .record(typeName, fields):
            let ptrs = try Value.makeAll(fields)
            var out: OpaquePointer?
            let status = withMorrowStr(typeName) { name in
                ptrs.withUnsafeBufferPointer { buf in
                    morrow_value_record_new(name, buf.baseAddress, buf.count, &out)
                }
            }
            try check(status, "record \(typeName)")
            return try nonNull(out, "record")
        case let .variant(typeName, variantName, fields):
            let ptrs = try Value.makeAll(fields)
            var out: OpaquePointer?
            let status = withMorrowStr(typeName) { type in
                withMorrowStr(variantName) { variant in
                    ptrs.withUnsafeBufferPointer { buf in
                        morrow_value_variant_new(type, variant, buf.baseAddress, buf.count, &out)
                    }
                }
            }
            try check(status, "variant \(typeName)::\(variantName)")
            return try nonNull(out, "variant")
        }
    }

    /// Converts every value; on failure frees the ones already built.
    static func makeAll(_ values: [Value]) throws -> [OpaquePointer?] {
        var ptrs: [OpaquePointer?] = []
        ptrs.reserveCapacity(values.count)
        do {
            for value in values {
                ptrs.append(try value.makeC())
            }
        } catch {
            for p in ptrs {
                morrow_value_free(p)
            }
            throw error
        }
        return ptrs
    }

    /// Copies the borrowed value at `p` into Swift.
    static func from(_ p: OpaquePointer) throws -> Value {
        let kind = morrow_value_kind_get(p)
        switch kind {
        case MORROW_VAL_UNIT:
            return .unit
        case MORROW_VAL_BOOL:
            var out = false
            try check(morrow_value_as_bool(p, &out), "as bool")
            return .bool(out)
        case MORROW_VAL_INT:
            var out: Int64 = 0
            try check(morrow_value_as_int(p, &out), "as int")
            return .int(out)
        case MORROW_VAL_FLOAT:
            var out: Double = 0
            try check(morrow_value_as_float(p, &out), "as float")
            return .float(out)
        case MORROW_VAL_STRING:
            var out = morrow_str()
            try check(morrow_value_as_str(p, &out), "as str")
            return .string(swiftString(out))
        case MORROW_VAL_LIST:
            var items: [Value] = []
            let count = morrow_value_len(p)
            items.reserveCapacity(count)
            for index in 0..<count {
                items.append(try from(try nonNull(morrow_value_list_get(p, index), "list get")))
            }
            return .list(items)
        case MORROW_VAL_MAP:
            var entries: [(MapKey, Value)] = []
            let count = morrow_value_len(p)
            entries.reserveCapacity(count)
            for index in 0..<count {
                var keyKind = MORROW_VAL_UNIT
                var intKey: Int64 = 0
                var strKey = morrow_str()
                var val: OpaquePointer?
                try check(morrow_value_map_entry(p, index, &keyKind, &intKey, &strKey, &val), "map entry")
                let key: MapKey = keyKind == MORROW_VAL_STRING ? .string(swiftString(strKey)) : .int(intKey)
                entries.append((key, try from(try nonNull(val, "map entry"))))
            }
            return .map(entries)
        case MORROW_VAL_RECORD, MORROW_VAL_VARIANT:
            var fields: [Value] = []
            let count = morrow_value_len(p)
            fields.reserveCapacity(count)
            for index in 0..<count {
                fields.append(try from(try nonNull(morrow_value_field_get(p, index), "field get")))
            }
            var typeName = morrow_str()
            try check(morrow_value_type_name(p, &typeName), "type name")
            if kind == MORROW_VAL_RECORD {
                return .record(typeName: swiftString(typeName), fields: fields)
            }
            var variantName = morrow_str()
            try check(morrow_value_variant_name(p, &variantName), "variant name")
            return .variant(typeName: swiftString(typeName), variantName: swiftString(variantName), fields: fields)
        default:
            throw MorrowError.status(.internalError, "unknown value kind \(kind.rawValue)")
        }
    }

    /// Copies an owned value into Swift and frees it.
    static func take(_ p: OpaquePointer?) throws -> Value {
        let p = try nonNull(p, "value")
        defer { morrow_value_free(p) }
        return try from(p)
    }
}

// MARK: - Compilation

/// An immutable compiled program.
public final class Program {
    let handle: OpaquePointer

    init(_ handle: OpaquePointer) {
        self.handle = handle
    }

    deinit {
        morrow_program_free(handle)
    }

    /// Decodes and validates an MRBC bytecode image.
    public static func load(_ image: [UInt8]) throws -> Program {
        try abiCheck.get()
        var out: OpaquePointer?
        let status = image.withUnsafeBufferPointer { morrow_program_load($0.baseAddress, $0.count, &out) }
        try check(status, "load program")
        return Program(try nonNull(out, "load program"))
    }

    /// Serializes the program as an MRBC bytecode image.
    public func encode() throws -> [UInt8] {
        var buf: OpaquePointer?
        try check(morrow_program_encode(handle, &buf), "encode program")
        return takeBuffer(buf)
    }

    public var logicalSize: UInt64 { morrow_program_logical_size(handle) }

    /// The canonical capability manifest: exports with the externs each may
    /// call, all externs, all user types, and the bytecode image's SHA-256.
    public func schemaJson() throws -> String {
        var buf: OpaquePointer?
        try check(morrow_program_schema_json(handle, &buf), "schema json")
        return takeBufferString(buf)
    }

    /// The sorted externs `exportName` can reach, as a JSON array.
    public func exportReachesJson(_ exportName: String) throws -> String {
        var buf: OpaquePointer?
        let status = withMorrowStr(exportName) { morrow_program_reaches_json(handle, $0, &buf) }
        try check(status, "reaches \(exportName)")
        return takeBufferString(buf)
    }

    /// Checks the program against a `morrow bindgen` contract manifest
    /// (its `contractJson`). Throws `MorrowError.status(.link, _)` naming the
    /// first violation, or `.invalidArgument` for a malformed manifest.
    public func verifyContract(_ contractJson: String) throws {
        let status = withMorrowStr(contractJson) { morrow_program_verify_contract_json(handle, $0) }
        if status != MORROW_OK {
            let detail = swiftString(morrow_last_error())
            throw MorrowError.status(Status(status), detail.isEmpty ? "verify contract" : detail)
        }
    }

    /// Replays a recorded JSON transcript offline against this program and
    /// returns the JSON replay report. Throws `MorrowError.status(.badState, _)` on divergence.
    public func replayJson(_ transcriptJson: String) throws -> String {
        var buf: OpaquePointer?
        let status = withMorrowStr(transcriptJson) { morrow_replay_json(handle, $0, &buf) }
        if status != MORROW_OK {
            let detail = swiftString(morrow_last_error())
            throw MorrowError.status(Status(status), detail.isEmpty ? "replay" : detail)
        }
        return takeBufferString(buf)
    }
}

/// A set of named in-memory modules.
public final class SourceSet {
    let handle: OpaquePointer

    public init() throws {
        try abiCheck.get()
        handle = try nonNull(morrow_sources_new(), "sources")
    }

    deinit {
        morrow_sources_free(handle)
    }

    public func add(_ name: String, _ text: String) throws {
        let status = withMorrowStr(name) { n in withMorrowStr(text) { t in morrow_sources_add(handle, n, t) } }
        try check(status, "add source \(name)")
    }

    /// Adds a module from raw bytes, which must be valid UTF-8.
    public func add(_ name: String, utf8Bytes: [UInt8]) throws {
        let status = withMorrowStr(name) { n in withMorrowStr(bytes: utf8Bytes) { t in morrow_sources_add(handle, n, t) } }
        try check(status, "add source \(name)")
    }

    /// Compiles the set starting at `root`. Throws `MorrowError.compile`.
    public func compile(root: String) throws -> Program {
        var program: OpaquePointer?
        var diags: OpaquePointer?
        let status = withMorrowStr(root) { morrow_compile(handle, $0, &program, &diags) }
        if status == MORROW_OK {
            morrow_diagnostics_free(diags)
            return Program(try nonNull(program, "compile"))
        }
        if let diags {
            let json = swiftString(morrow_diagnostics_json(diags))
            morrow_diagnostics_free(diags)
            throw MorrowError.compile(diagnosticsJson: json)
        }
        try check(status, "compile")
        throw MorrowError.status(.internalError, "compile")
    }
}

// MARK: - Linking

/// A synchronous host function. Throw `MorrowError.host` to fail the call.
public typealias HostFunction = ([Value]) throws -> Value
/// An asynchronous host function, usable with `Vm.callAsync`.
public typealias AsyncHostFunction = @Sendable ([Value]) async throws -> Value

enum HostBinding {
    case synchronous(HostFunction)
    case asynchronous(AsyncHostFunction)
}

/// A registry of host functions.
public final class Linker {
    let handle: OpaquePointer
    var hosts: [String: HostBinding] = [:]

    public init() throws {
        try abiCheck.get()
        handle = try nonNull(morrow_linker_new(), "linker")
    }

    deinit {
        morrow_linker_free(handle)
    }

    /// Binds `fn` to `qualifiedName`, for example `"host.lookup"`.
    public func bind(_ qualifiedName: String, _ fn: @escaping HostFunction) throws {
        try deferExtern(qualifiedName)
        hosts[qualifiedName] = .synchronous(fn)
    }

    /// Binds an async `fn`; programs calling it must run with `Vm.callAsync`.
    public func bindAsync(_ qualifiedName: String, _ fn: @escaping AsyncHostFunction) throws {
        try deferExtern(qualifiedName)
        hosts[qualifiedName] = .asynchronous(fn)
    }

    /// Declares `qualifiedName` deferred without a Swift function. A stepped
    /// run stops with `.hostCall` when the program calls it.
    public func deferExtern(_ qualifiedName: String) throws {
        let status = withMorrowStr(qualifiedName) { morrow_linker_defer(handle, $0) }
        try check(status, "defer \(qualifiedName)")
    }

    /// Links `program`. The instance keeps a snapshot of the bound functions.
    public func instantiate(_ program: Program) throws -> Instance {
        var out: OpaquePointer?
        try check(morrow_linker_instantiate(handle, program.handle, &out), "instantiate")
        return Instance(try nonNull(out, "instantiate"), hosts: hosts)
    }
}

/// A program linked against host functions.
public final class Instance {
    let handle: OpaquePointer
    let hosts: [String: HostBinding]

    init(_ handle: OpaquePointer, hosts: [String: HostBinding]) {
        self.handle = handle
        self.hosts = hosts
    }

    deinit {
        morrow_instance_free(handle)
    }
}

// MARK: - Execution

/// A deferred host call. Name and arguments are Swift copies.
public struct HostCall: Sendable, Equatable {
    public var name: String
    public var args: [Value]
}

/// The outcome of one `Vm.resume` slice.
public enum Step: Sendable, Equatable {
    case done(Value, Stats)
    case yielded
    case hostCall(HostCall)
}

/// A finished run.
public struct CallOutcome: Sendable, Equatable {
    public var value: Value
    public var stats: Stats
}

/// A reusable virtual machine with at most one active run.
public final class Vm {
    /// A slice size that runs until the run finishes or calls the host.
    public static let unlimitedSlice = UInt64.max

    let handle: OpaquePointer

    public init() throws {
        try abiCheck.get()
        handle = try nonNull(morrow_vm_new(), "vm")
    }

    deinit {
        morrow_vm_free(handle)
    }

    // MARK: Raw stepped API

    /// Begins a stepped run without executing any instruction. The fuel limit
    /// covers the whole run. The VM keeps its own reference to the instance.
    public func start(_ instance: Instance, _ exportName: String, _ args: [Value] = [], limits: Limits? = nil) throws {
        let ptrs = try Value.makeAll(args)
        defer {
            for p in ptrs {
                morrow_value_free(p)
            }
        }
        var trap: OpaquePointer?
        let status = withMorrowStr(exportName) { name in
            withLimits(limits) { lp in
                ptrs.withUnsafeBufferPointer { buf in
                    morrow_vm_start(handle, instance.handle, name, buf.baseAddress, buf.count, lp, &trap)
                }
            }
        }
        if status == MORROW_ERR_TRAP, let trap {
            throw MorrowError.trap(takeTrap(trap))
        }
        try check(status, "start \(exportName)")
    }

    /// Runs until the run finishes, calls a deferred extern, or has used at
    /// least `sliceFuel` fuel in this slice. Throws `MorrowError.trap` when
    /// the run traps, including a trap caused by the previous provide.
    public func resume(sliceFuel: UInt64 = Vm.unlimitedSlice) throws -> Step {
        var kind = MORROW_STEP_DONE
        var result: OpaquePointer?
        var trap: OpaquePointer?
        var stats = morrow_stats()
        let status = morrow_vm_resume(handle, sliceFuel, &kind, &result, &trap, &stats)
        if status == MORROW_ERR_TRAP, let trap {
            throw MorrowError.trap(takeTrap(trap))
        }
        try check(status, "resume")
        switch kind {
        case MORROW_STEP_DONE:
            return .done(try Value.take(result), Stats(stats))
        case MORROW_STEP_YIELDED:
            return .yielded
        default:
            return .hostCall(try pendingCall())
        }
    }

    /// Copies the pending deferred call out of the VM.
    public func pendingCall() throws -> HostCall {
        var name = morrow_str()
        var args: UnsafePointer<OpaquePointer?>?
        var argc = 0
        try check(morrow_vm_pending_call(handle, &name, &args, &argc), "pending call")
        var values: [Value] = []
        values.reserveCapacity(argc)
        if let args {
            for arg in UnsafeBufferPointer(start: args, count: argc) {
                values.append(try Value.from(try nonNull(arg, "pending arg")))
            }
        }
        return HostCall(name: swiftString(name), args: values)
    }

    /// Answers the pending call. Returns `false` when the reply made the run
    /// trap (for example a reply of the wrong type); the next `resume` throws it.
    @discardableResult
    public func provide(_ reply: Value, hostFuel: UInt64 = 0) throws -> Bool {
        let p = try reply.makeC()
        // morrow_vm_provide consumes the value even when it fails.
        let status = morrow_vm_provide(handle, p, hostFuel)
        if status == MORROW_ERR_TRAP {
            return false
        }
        try check(status, "provide")
        return true
    }

    /// Fails the pending call with a HostError trap carrying `message`.
    /// Returns `false`; the next `resume` throws the trap.
    @discardableResult
    public func provideError(_ message: String) throws -> Bool {
        let status = withMorrowStr(message) { morrow_vm_provide_error(handle, $0) }
        if status == MORROW_ERR_TRAP {
            return false
        }
        try check(status, "provide error")
        return true
    }

    /// Abandons the active run, if any. The VM is idle afterwards.
    public func cancel() {
        morrow_vm_cancel(handle)
    }

    /// Enables or disables flight recording for subsequent runs on this VM.
    public func setRecording(_ enabled: Bool) throws {
        try check(morrow_vm_set_recording(handle, enabled), "set recording")
    }

    /// Takes the latest completed transcript JSON, or `nil` when none is available.
    public func takeTranscriptJson() throws -> String? {
        var buf: OpaquePointer?
        let status = morrow_vm_take_transcript_json(handle, &buf)
        if status == MORROW_ERR_NOT_FOUND {
            return nil
        }
        try check(status, "take transcript json")
        return takeBufferString(buf)
    }

    // MARK: Driven calls

    /// Runs `exportName` to completion, answering deferred calls with
    /// `hosts` first and then the functions bound on the instance's linker.
    ///
    /// Throws `MorrowError.trap` on a trap. An error other than
    /// `MorrowError.host` from a host function cancels the run and propagates.
    public func call(
        _ instance: Instance,
        _ exportName: String,
        _ args: [Value] = [],
        limits: Limits? = nil,
        sliceFuel: UInt64 = Vm.unlimitedSlice,
        hosts: [String: HostFunction] = [:]
    ) throws -> CallOutcome {
        try start(instance, exportName, args, limits: limits)
        do {
            while true {
                switch try resume(sliceFuel: sliceFuel) {
                case let .done(value, stats):
                    return CallOutcome(value: value, stats: stats)
                case .yielded:
                    continue
                case let .hostCall(call):
                    let fn: HostFunction
                    if let override = hosts[call.name] {
                        fn = override
                    } else {
                        switch instance.hosts[call.name] {
                        case let .synchronous(bound)?:
                            fn = bound
                        case .asynchronous?:
                            throw MorrowError.status(
                                .invalidArgument, "host function \(call.name) is async; use callAsync")
                        case nil:
                            try provideError("no host function bound for \(call.name)")
                            continue
                        }
                    }
                    let reply: Value
                    do {
                        reply = try fn(call.args)
                    } catch let MorrowError.host(message) {
                        try provideError(message)
                        continue
                    }
                    try provide(reply)
                }
            }
        } catch {
            cancel()
            throw error
        }
    }

    /// Like `call`, but awaits async host functions, gives other tasks a turn
    /// after every yielded slice, and cancels the run when the task is cancelled.
    public func callAsync(
        _ instance: Instance,
        _ exportName: String,
        _ args: [Value] = [],
        limits: Limits? = nil,
        sliceFuel: UInt64 = Vm.unlimitedSlice,
        hosts: [String: AsyncHostFunction] = [:]
    ) async throws -> CallOutcome {
        try start(instance, exportName, args, limits: limits)
        do {
            while true {
                try Task.checkCancellation()
                switch try resume(sliceFuel: sliceFuel) {
                case let .done(value, stats):
                    return CallOutcome(value: value, stats: stats)
                case .yielded:
                    await Task.yield()
                case let .hostCall(call):
                    let reply: Value
                    do {
                        if let override = hosts[call.name] {
                            reply = try await override(call.args)
                        } else {
                            switch instance.hosts[call.name] {
                            case let .synchronous(bound)?:
                                reply = try bound(call.args)
                            case let .asynchronous(bound)?:
                                reply = try await bound(call.args)
                            case nil:
                                try provideError("no host function bound for \(call.name)")
                                continue
                            }
                        }
                    } catch let MorrowError.host(message) {
                        try provideError(message)
                        continue
                    }
                    try provide(reply)
                }
            }
        } catch {
            cancel()
            throw error
        }
    }
}
