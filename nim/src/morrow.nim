## Idiomatic Nim RAII wrapper over the Morrow C99 ABI (`c/include/morrow.h`).
##
## - Owning handles (`SourceSet`, `Program`, `Linker`, `Instance`, `Vm`, `Value`)
##   are move-only types freed deterministically via `=destroy`.
## - `ValueRef` is a borrowed read-only view valid while its owner lives.
## - Host functions never cross the C ABI as function pointers. `bindHost`
##   defers the extern and stores a Nim closure; `call` drives the stepped ABI.

import std/[options, tables]
import morrow/c_abi

export MorrowAbiVersion, MorrowStatus, MorrowTrapKind, MorrowStepKind, MorrowValueKind

type
  Limits* = object
    fuel*: uint64
    memoryBytes*: uint64
    callDepth*: uint32

  Stats* = object
    fuelUsed*: uint64
    memPeak*: uint64

  TrapInfo* = object
    kind*: MorrowTrapKind
    message*: string
    json*: string
    stats*: Stats

  MorrowError* = object of CatchableError
    status*: MorrowStatus
    trap*: Option[TrapInfo]
    diagnosticsJson*: string

  HostCallError* = object of CatchableError

  ValueRef* = object
    handle: MorrowValuePtr

  Value* = object
    handle: MorrowValuePtr

  MapKeyKind* = enum
    mkInt
    mkString

  MapKey* = object
    case kind*: MapKeyKind
    of mkInt:
      intKey*: int64
    of mkString:
      strKey*: string

  MapEntry* = object
    key*: MapKey
    value*: ValueRef

  SourceSet* = object
    handle: MorrowSourcesPtr

  Program* = object
    handle: MorrowProgramPtr

  HostFn* = proc(args: openArray[ValueRef]): Value {.closure.}

  Linker* = object
    handle: MorrowLinkerPtr
    hosts: Table[string, HostFn]

  Instance* = object
    handle: MorrowInstancePtr
    hosts: Table[string, HostFn]

  PendingCall* = object
    name*: string
    args*: seq[Value]

  Step* = object
    case kind*: MorrowStepKind
    of mskDone:
      value*: Value
      stats*: Stats
    of mskYielded:
      discard
    of mskHostCall:
      hostCall*: PendingCall

  CallOutcome* = object
    value*: Value
    stats*: Stats

  Vm* = object
    handle: MorrowVmPtr

proc defaultLimits*(): Limits =
  Limits(fuel: 100_000'u64, memoryBytes: 1024'u64 * 1024'u64, callDepth: 64'u32)

proc abiVersion*(): uint32 =
  morrow_abi_version()

# ---------------------------------------------------------------------------
# Internal helpers
# ---------------------------------------------------------------------------

proc toCStr(s: string): MorrowStr =
  if s.len == 0:
    MorrowStr(`ptr`: nil, len: 0)
  else:
    MorrowStr(`ptr`: cast[ptr char](unsafeAddr s[0]), len: csize_t(s.len))

proc copyCStr(v: MorrowStr): string =
  if v.`ptr` == nil or v.len == 0:
    return ""
  result = newString(int(v.len))
  copyMem(addr result[0], v.`ptr`, int(v.len))

proc takeBufferBytes(buf: MorrowBufferPtr): seq[uint8] =
  defer: morrow_buffer_free(buf)
  let view = morrow_buffer_bytes(buf)
  if view.`ptr` == nil or view.len == 0:
    return @[]
  result = newSeq[uint8](int(view.len))
  copyMem(addr result[0], view.`ptr`, int(view.len))

proc takeBufferString(buf: MorrowBufferPtr): string =
  defer: morrow_buffer_free(buf)
  let view = morrow_buffer_bytes(buf)
  if view.`ptr` == nil or view.len == 0:
    return ""
  result = newString(int(view.len))
  copyMem(addr result[0], view.`ptr`, int(view.len))

proc toCLimits(l: Limits): MorrowLimits =
  MorrowLimits(fuel: l.fuel, memoryBytes: l.memoryBytes, callDepth: l.callDepth)

proc fromCStats(s: MorrowStats): Stats =
  Stats(fuelUsed: s.fuelUsed, memPeak: s.memPeak)

proc statusName(s: MorrowStatus): string =
  case s
  of msOk: "ok"
  of msErrInvalidArg: "invalid argument"
  of msErrCompile: "compile error"
  of msErrLink: "link error"
  of msErrTrap: "trap"
  of msErrType: "type mismatch"
  of msErrNotFound: "not found"
  of msErrReentrant: "re-entrant VM call"
  of msErrBadBytecode: "bad bytecode"
  of msErrUtf8: "invalid UTF-8"
  of msErrNonFinite: "non-finite float"
  of msErrBadState: "bad state"
  of msErrCheckpoint: "invalid checkpoint"
  of msErrInternal: "internal error"

proc raiseStatus(status: MorrowStatus, context: string) {.noreturn.} =
  var err = newException(MorrowError, context & ": " & statusName(status))
  err.status = status
  raise err

proc check(status: MorrowStatus, context: string) =
  if status != msOk:
    raiseStatus(status, context)

proc takeTrap(raw: MorrowTrapPtr): TrapInfo =
  defer: morrow_trap_free(raw)
  TrapInfo(
    kind: morrow_trap_kind_get(raw),
    message: copyCStr(morrow_trap_message(raw)),
    json: copyCStr(morrow_trap_json(raw)),
    stats: fromCStats(morrow_trap_stats(raw))
  )

proc raiseTrap(raw: MorrowTrapPtr) {.noreturn.} =
  let info = takeTrap(raw)
  var err = newException(MorrowError, info.message)
  err.status = msErrTrap
  err.trap = some(info)
  raise err

# ---------------------------------------------------------------------------
# RAII destructors (move-only handles)
# ---------------------------------------------------------------------------

proc `=destroy`*(v: Value) =
  if v.handle != nil:
    morrow_value_free(v.handle)

proc `=copy`*(dest: var Value; source: Value) {.error.}

proc `=destroy`*(s: SourceSet) =
  if s.handle != nil:
    morrow_sources_free(s.handle)

proc `=copy`*(dest: var SourceSet; source: SourceSet) {.error.}

proc `=destroy`*(p: Program) =
  if p.handle != nil:
    morrow_program_free(p.handle)

proc `=copy`*(dest: var Program; source: Program) {.error.}

proc `=destroy`*(l: Linker) =
  if l.handle != nil:
    morrow_linker_free(l.handle)

proc `=copy`*(dest: var Linker; source: Linker) {.error.}

proc `=destroy`*(i: Instance) =
  if i.handle != nil:
    morrow_instance_free(i.handle)

proc `=copy`*(dest: var Instance; source: Instance) {.error.}

proc `=destroy`*(vm: Vm) =
  if vm.handle != nil:
    morrow_vm_free(vm.handle)

proc `=copy`*(dest: var Vm; source: Vm) {.error.}

# ---------------------------------------------------------------------------
# Value and ValueRef
# ---------------------------------------------------------------------------

proc wrapValue(p: MorrowValuePtr): Value =
  if p == nil:
    raiseStatus(msErrInternal, "null value handle")
  Value(handle: p)

proc release(v: var Value): MorrowValuePtr =
  result = v.handle
  v.handle = nil

proc valid*(v: ValueRef): bool = v.handle != nil
proc valid*(v: Value): bool = v.handle != nil
proc view*(v: Value): ValueRef = ValueRef(handle: v.handle)

proc kind*(v: ValueRef): MorrowValueKind =
  morrow_value_kind_get(v.handle)

proc asBool*(v: ValueRef): bool =
  check(morrow_value_as_bool(v.handle, addr result), "asBool")

proc asInt*(v: ValueRef): int64 =
  check(morrow_value_as_int(v.handle, addr result), "asInt")

proc asFloat*(v: ValueRef): float64 =
  var raw: cdouble = 0.0
  check(morrow_value_as_float(v.handle, addr raw), "asFloat")
  float64(raw)

proc asStr*(v: ValueRef): string =
  var raw: MorrowStr
  check(morrow_value_as_str(v.handle, addr raw), "asStr")
  copyCStr(raw)

proc len*(v: ValueRef): int =
  int(morrow_value_len(v.handle))

proc at*(v: ValueRef, index: int): Option[ValueRef] =
  if index < 0:
    return none(ValueRef)
  let p = morrow_value_list_get(v.handle, csize_t(index))
  if p == nil: none(ValueRef) else: some(ValueRef(handle: p))

proc field*(v: ValueRef, index: int): Option[ValueRef] =
  if index < 0:
    return none(ValueRef)
  let p = morrow_value_field_get(v.handle, csize_t(index))
  if p == nil: none(ValueRef) else: some(ValueRef(handle: p))

proc mapEntry*(v: ValueRef, index: int): MapEntry =
  if index < 0:
    raiseStatus(msErrNotFound, "mapEntry")
  var keyKind: MorrowValueKind
  var intKey: int64
  var strKey: MorrowStr
  var valPtr: MorrowValuePtr
  check(
    morrow_value_map_entry(v.handle, csize_t(index), addr keyKind, addr intKey, addr strKey, addr valPtr),
    "mapEntry"
  )
  let key =
    if keyKind == mvkString:
      MapKey(kind: mkString, strKey: copyCStr(strKey))
    else:
      MapKey(kind: mkInt, intKey: intKey)
  MapEntry(key: key, value: ValueRef(handle: valPtr))

proc typeName*(v: ValueRef): string =
  var raw: MorrowStr
  check(morrow_value_type_name(v.handle, addr raw), "typeName")
  copyCStr(raw)

proc variantName*(v: ValueRef): string =
  var raw: MorrowStr
  check(morrow_value_variant_name(v.handle, addr raw), "variantName")
  copyCStr(raw)

proc formatCanonical*(v: ValueRef): string =
  var buf: MorrowBufferPtr
  check(morrow_value_format_canonical(v.handle, addr buf), "formatCanonical")
  takeBufferString(buf)

proc newUnit*(): Value = wrapValue(morrow_value_unit())
proc newBool*(b: bool): Value = wrapValue(morrow_value_bool(b))
proc newInt*(n: int64): Value = wrapValue(morrow_value_int(n))

proc newFloat*(f: float64): Value =
  var outVal: MorrowValuePtr
  check(morrow_value_float(cdouble(f), addr outVal), "newFloat")
  wrapValue(outVal)

proc newString*(s: string): Value =
  var outVal: MorrowValuePtr
  check(morrow_value_string(toCStr(s), addr outVal), "newString")
  wrapValue(outVal)

proc newList*(): Value = wrapValue(morrow_value_list_new())
proc newMap*(): Value = wrapValue(morrow_value_map_new())

proc push*(list: var Value, elem: sink Value) =
  var owned = elem
  let raw = owned.release()
  check(morrow_value_list_push(list.handle, raw), "push")

proc insert*(map: var Value, key: int64, val: sink Value) =
  var owned = val
  let raw = owned.release()
  check(morrow_value_map_insert_int(map.handle, key, raw), "insert")

proc insert*(map: var Value, key: string, val: sink Value) =
  var owned = val
  let raw = owned.release()
  check(morrow_value_map_insert_str(map.handle, toCStr(key), raw), "insert")

proc newRecord*(typeName: string, fields: var openArray[Value]): Value =
  var ptrs = newSeq[MorrowValuePtr](fields.len)
  for i in 0 ..< fields.len:
    ptrs[i] = fields[i].release()
  var outVal: MorrowValuePtr
  let arrPtr = if ptrs.len == 0: nil else: cast[MorrowValuePtrArray](addr ptrs[0])
  check(morrow_value_record_new(toCStr(typeName), arrPtr, csize_t(ptrs.len), addr outVal), "newRecord")
  wrapValue(outVal)

proc newVariant*(typeName: string, variantName: string, fields: var openArray[Value]): Value =
  var ptrs = newSeq[MorrowValuePtr](fields.len)
  for i in 0 ..< fields.len:
    ptrs[i] = fields[i].release()
  var outVal: MorrowValuePtr
  let arrPtr = if ptrs.len == 0: nil else: cast[MorrowValuePtrArray](addr ptrs[0])
  check(
    morrow_value_variant_new(toCStr(typeName), toCStr(variantName), arrPtr, csize_t(ptrs.len), addr outVal),
    "newVariant"
  )
  wrapValue(outVal)

proc newVariant*(typeName: string, variantName: string): Value =
  var outVal: MorrowValuePtr
  check(
    morrow_value_variant_new(toCStr(typeName), toCStr(variantName), nil, 0, addr outVal),
    "newVariant"
  )
  wrapValue(outVal)

proc newSome*(inner: sink Value): Value =
  var fields: array[1, Value]
  fields[0] = inner
  newVariant("Option", "Some", fields)

proc newNone*(): Value =
  newVariant("Option", "None")

proc newOk*(inner: sink Value): Value =
  var fields: array[1, Value]
  fields[0] = inner
  newVariant("Result", "Ok", fields)

proc newErr*(inner: sink Value): Value =
  var fields: array[1, Value]
  fields[0] = inner
  newVariant("Result", "Err", fields)

proc clone*(v: ValueRef): Value =
  case v.kind()
  of mvkUnit: newUnit()
  of mvkBool: newBool(v.asBool())
  of mvkInt: newInt(v.asInt())
  of mvkFloat: newFloat(v.asFloat())
  of mvkString: newString(v.asStr())
  of mvkList:
    var outList = newList()
    for i in 0 ..< v.len():
      let elem = v.at(i)
      if elem.isNone:
        raiseStatus(msErrInternal, "clone list")
      outList.push(elem.get().clone())
    outList
  of mvkMap:
    var outMap = newMap()
    for i in 0 ..< v.len():
      let entry = v.mapEntry(i)
      case entry.key.kind
      of mkInt: outMap.insert(entry.key.intKey, entry.value.clone())
      of mkString: outMap.insert(entry.key.strKey, entry.value.clone())
    outMap
  of mvkRecord:
    var fields = newSeq[Value](v.len())
    for i in 0 ..< v.len():
      let f = v.field(i)
      if f.isNone:
        raiseStatus(msErrInternal, "clone record")
      fields[i] = f.get().clone()
    newRecord(v.typeName(), fields)
  of mvkVariant:
    var fields = newSeq[Value](v.len())
    for i in 0 ..< v.len():
      let f = v.field(i)
      if f.isNone:
        raiseStatus(msErrInternal, "clone variant")
      fields[i] = f.get().clone()
    newVariant(v.typeName(), v.variantName(), fields)

# ---------------------------------------------------------------------------
# SourceSet & Program
# ---------------------------------------------------------------------------

proc newSourceSet*(): SourceSet =
  let p = morrow_sources_new()
  if p == nil:
    raiseStatus(msErrInternal, "newSourceSet")
  SourceSet(handle: p)

proc add*(s: var SourceSet, name: string, text: string) =
  check(morrow_sources_add(s.handle, toCStr(name), toCStr(text)), "SourceSet.add")

proc compile*(s: SourceSet, rootModule: string): Program =
  var prog: MorrowProgramPtr
  var diags: MorrowDiagnosticsPtr
  let status = morrow_compile(s.handle, toCStr(rootModule), addr prog, addr diags)
  if status == msOk:
    morrow_diagnostics_free(diags)
    if prog == nil:
      raiseStatus(msErrInternal, "compile")
    return Program(handle: prog)
  if diags != nil:
    defer: morrow_diagnostics_free(diags)
    let json = copyCStr(morrow_diagnostics_json(diags))
    var err = newException(MorrowError, json)
    err.status = status
    err.diagnosticsJson = json
    raise err
  raiseStatus(status, "compile")

proc loadProgram*(image: openArray[uint8]): Program =
  var prog: MorrowProgramPtr
  let dataPtr = if image.len == 0: nil else: unsafeAddr image[0]
  check(morrow_program_load(dataPtr, csize_t(image.len), addr prog), "loadProgram")
  if prog == nil:
    raiseStatus(msErrInternal, "loadProgram")
  Program(handle: prog)

proc encode*(p: Program): seq[uint8] =
  var buf: MorrowBufferPtr
  check(morrow_program_encode(p.handle, addr buf), "Program.encode")
  takeBufferBytes(buf)

proc logicalSize*(p: Program): uint64 =
  morrow_program_logical_size(p.handle)

proc schemaJson*(p: Program): string =
  var buf: MorrowBufferPtr
  check(morrow_program_schema_json(p.handle, addr buf), "Program.schemaJson")
  takeBufferString(buf)

proc exportReachesJson*(p: Program, exportName: string): string =
  var buf: MorrowBufferPtr
  check(morrow_program_reaches_json(p.handle, toCStr(exportName), addr buf), "Program.exportReachesJson")
  takeBufferString(buf)

proc replayJson*(p: Program, transcriptJson: string): string =
  var buf: MorrowBufferPtr
  let status = morrow_replay_json(p.handle, toCStr(transcriptJson), addr buf)
  if status != msOk:
    let detail = copyCStr(morrow_last_error())
    let msg = if detail.len > 0: detail else: "replayJson: " & statusName(status)
    var err = newException(MorrowError, msg)
    err.status = status
    raise err
  takeBufferString(buf)

# ---------------------------------------------------------------------------
# Linker & Instance
# ---------------------------------------------------------------------------

proc newLinker*(): Linker =
  let p = morrow_linker_new()
  if p == nil:
    raiseStatus(msErrInternal, "newLinker")
  Linker(handle: p, hosts: initTable[string, HostFn]())

proc deferExtern*(l: var Linker, qualifiedName: string) =
  check(morrow_linker_defer(l.handle, toCStr(qualifiedName)), "Linker.deferExtern")

proc bindHost*(l: var Linker, qualifiedName: string, fn: HostFn) =
  if fn == nil:
    raiseStatus(msErrInvalidArg, "Linker.bindHost")
  l.deferExtern(qualifiedName)
  l.hosts[qualifiedName] = fn

proc instantiate*(l: Linker, program: Program): Instance =
  var inst: MorrowInstancePtr
  check(morrow_linker_instantiate(l.handle, program.handle, addr inst), "Linker.instantiate")
  if inst == nil:
    raiseStatus(msErrInternal, "Linker.instantiate")
  Instance(handle: inst, hosts: l.hosts)

# ---------------------------------------------------------------------------
# Vm
# ---------------------------------------------------------------------------

proc newVm*(): Vm =
  let p = morrow_vm_new()
  if p == nil:
    raiseStatus(msErrInternal, "newVm")
  Vm(handle: p)

proc setRecording*(vm: var Vm, enabled: bool) =
  check(morrow_vm_set_recording(vm.handle, enabled), "Vm.setRecording")

proc takeTranscriptJson*(vm: var Vm): string =
  var buf: MorrowBufferPtr
  check(morrow_vm_take_transcript_json(vm.handle, addr buf), "Vm.takeTranscriptJson")
  takeBufferString(buf)

proc argRefs*(call: PendingCall): seq[ValueRef] =
  result = newSeq[ValueRef](call.args.len)
  for i in 0 ..< call.args.len:
    result[i] = call.args[i].view()

proc pendingCall*(vm: Vm): PendingCall =
  var name: MorrowStr
  var rawArgs: MorrowValuePtrArray
  var argc: csize_t
  check(morrow_vm_pending_call(vm.handle, addr name, addr rawArgs, addr argc), "Vm.pendingCall")
  var ownedArgs = newSeq[Value](int(argc))
  for i in 0 ..< int(argc):
    ownedArgs[i] = ValueRef(handle: rawArgs[i]).clone()
  PendingCall(name: copyCStr(name), args: move(ownedArgs))

proc start*(
  vm: var Vm,
  instance: Instance,
  exportName: string,
  args: openArray[ValueRef] = [],
  limits: Option[Limits] = none(Limits)
) =
  var ptrs = newSeq[MorrowValuePtr](args.len)
  for i in 0 ..< args.len:
    ptrs[i] = args[i].handle
  var cLimits: MorrowLimits
  var limitsPtr: ptr MorrowLimits = nil
  if limits.isSome:
    cLimits = toCLimits(limits.get())
    limitsPtr = addr cLimits
  var trap: MorrowTrapPtr
  let arrPtr = if ptrs.len == 0: nil else: cast[MorrowValuePtrArray](addr ptrs[0])
  let status = morrow_vm_start(
    vm.handle,
    instance.handle,
    toCStr(exportName),
    arrPtr,
    csize_t(ptrs.len),
    limitsPtr,
    addr trap
  )
  if status == msErrTrap and trap != nil:
    raiseTrap(trap)
  check(status, "Vm.start")

proc resume*(vm: var Vm, sliceFuel: uint64 = high(uint64)): Step =
  var kind: MorrowStepKind
  var resVal: MorrowValuePtr
  var trap: MorrowTrapPtr
  var stats: MorrowStats
  let status = morrow_vm_resume(vm.handle, sliceFuel, addr kind, addr resVal, addr trap, addr stats)
  if status == msErrTrap and trap != nil:
    raiseTrap(trap)
  check(status, "Vm.resume")
  case kind
  of mskDone:
    Step(kind: mskDone, value: wrapValue(resVal), stats: fromCStats(stats))
  of mskYielded:
    Step(kind: mskYielded)
  of mskHostCall:
    Step(kind: mskHostCall, hostCall: vm.pendingCall())

proc provide*(vm: var Vm, reply: sink Value, hostFuel: uint64 = 0): MorrowStatus =
  var owned = reply
  let raw = owned.release()
  let status = morrow_vm_provide(vm.handle, raw, hostFuel)
  if status == msOk or status == msErrTrap:
    return status
  raiseStatus(status, "Vm.provide")

proc provideError*(vm: var Vm, message: string): MorrowStatus =
  let status = morrow_vm_provide_error(vm.handle, toCStr(message))
  if status == msOk or status == msErrTrap:
    return status
  raiseStatus(status, "Vm.provideError")

proc cancel*(vm: var Vm) =
  morrow_vm_cancel(vm.handle)

proc call*(
  vm: var Vm,
  instance: Instance,
  exportName: string,
  args: openArray[ValueRef] = [],
  limits: Option[Limits] = none(Limits),
  sliceFuel: uint64 = high(uint64)
): CallOutcome =
  vm.start(instance, exportName, args, limits)
  while true:
    var step: Step
    try:
      step = vm.resume(sliceFuel)
    except CatchableError:
      vm.cancel()
      raise
    case step.kind
    of mskDone:
      return CallOutcome(value: move(step.value), stats: step.stats)
    of mskYielded:
      continue
    of mskHostCall:
      if step.hostCall.name notin instance.hosts:
        discard vm.provideError("no host function bound for " & step.hostCall.name)
        continue
      let fn = instance.hosts[step.hostCall.name]
      try:
        let refs = step.hostCall.argRefs()
        var reply = fn(refs)
        discard vm.provide(move(reply), 0)
      except HostCallError as e:
        discard vm.provideError(e.msg)
      except CatchableError:
        vm.cancel()
        raise
