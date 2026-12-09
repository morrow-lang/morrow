## Low-level C99 ABI bindings for Morrow (`c/include/morrow.h`, ABI version 1).

const
  MorrowAbiVersion* = 1'u32

type
  MorrowStatus* {.size: sizeof(cint).} = enum
    msOk = 0
    msErrInvalidArg = 1
    msErrCompile = 2
    msErrLink = 3
    msErrTrap = 4
    msErrType = 5
    msErrNotFound = 6
    msErrReentrant = 7
    msErrBadBytecode = 8
    msErrUtf8 = 9
    msErrNonFinite = 10
    msErrBadState = 11
    msErrCheckpoint = 12
    msErrInternal = 255

  MorrowTrapKind* {.size: sizeof(cint).} = enum
    mtkNone = 0
    mtkOutOfFuel = 1
    mtkOutOfMemory = 2
    mtkCallDepthExceeded = 3
    mtkIntegerOverflow = 4
    mtkDivisionByZero = 5
    mtkFloatNotFinite = 6
    mtkIndexOutOfBounds = 7
    mtkKeyNotFound = 8
    mtkHostError = 9
    mtkHostTypeMismatch = 10
    mtkBadBytecode = 11
    mtkAssertionFailed = 12

  MorrowStepKind* {.size: sizeof(cint).} = enum
    mskDone = 0
    mskYielded = 1
    mskHostCall = 2

  MorrowValueKind* {.size: sizeof(cint).} = enum
    mvkUnit = 0
    mvkBool = 1
    mvkInt = 2
    mvkFloat = 3
    mvkString = 4
    mvkList = 5
    mvkMap = 6
    mvkRecord = 7
    mvkVariant = 8

  MorrowStr* {.bycopy.} = object
    `ptr`*: ptr char
    len*: csize_t

  MorrowBytes* {.bycopy.} = object
    `ptr`*: ptr uint8
    len*: csize_t

  MorrowLimits* {.bycopy.} = object
    fuel*: uint64
    memoryBytes*: uint64
    callDepth*: uint32

  MorrowStats* {.bycopy.} = object
    fuelUsed*: uint64
    memPeak*: uint64

  MorrowSourcesObj = object
  MorrowProgramObj = object
  MorrowDiagnosticsObj = object
  MorrowLinkerObj = object
  MorrowInstanceObj = object
  MorrowVmObj = object
  MorrowValueObj = object
  MorrowTrapObj = object
  MorrowCallObj = object
  MorrowBufferObj = object

  MorrowSourcesPtr* = ptr MorrowSourcesObj
  MorrowProgramPtr* = ptr MorrowProgramObj
  MorrowDiagnosticsPtr* = ptr MorrowDiagnosticsObj
  MorrowLinkerPtr* = ptr MorrowLinkerObj
  MorrowInstancePtr* = ptr MorrowInstanceObj
  MorrowVmPtr* = ptr MorrowVmObj
  MorrowValuePtr* = ptr MorrowValueObj
  MorrowTrapPtr* = ptr MorrowTrapObj
  MorrowCallPtr* = ptr MorrowCallObj
  MorrowBufferPtr* = ptr MorrowBufferObj

  MorrowValuePtrArray* = ptr UncheckedArray[MorrowValuePtr]

  MorrowHostFn* = proc(
    userdata: pointer,
    call: MorrowCallPtr,
    args: MorrowValuePtrArray,
    argc: csize_t,
    outResult: ptr MorrowValuePtr
  ): MorrowStatus {.cdecl.}

  MorrowDropFn* = proc(userdata: pointer) {.cdecl.}

{.push cdecl, importc.}

# ABI version
proc morrow_abi_version*(): uint32

# Owned byte buffer
proc morrow_buffer_bytes*(buf: MorrowBufferPtr): MorrowBytes
proc morrow_buffer_free*(buf: MorrowBufferPtr)

# Source set & compilation
proc morrow_sources_new*(): MorrowSourcesPtr
proc morrow_sources_add*(sources: MorrowSourcesPtr, name: MorrowStr, text: MorrowStr): MorrowStatus
proc morrow_sources_free*(sources: MorrowSourcesPtr)

proc morrow_compile*(
  sources: MorrowSourcesPtr,
  rootModule: MorrowStr,
  outProgram: ptr MorrowProgramPtr,
  outDiags: ptr MorrowDiagnosticsPtr
): MorrowStatus

proc morrow_program_load*(
  bytes: ptr uint8,
  len: csize_t,
  outProgram: ptr MorrowProgramPtr
): MorrowStatus
proc morrow_program_encode*(
  program: MorrowProgramPtr,
  outBuf: ptr MorrowBufferPtr
): MorrowStatus
proc morrow_program_logical_size*(program: MorrowProgramPtr): uint64
proc morrow_program_schema_json*(
  program: MorrowProgramPtr,
  outBuf: ptr MorrowBufferPtr
): MorrowStatus
proc morrow_program_reaches_json*(
  program: MorrowProgramPtr,
  exportName: MorrowStr,
  outBuf: ptr MorrowBufferPtr
): MorrowStatus
proc morrow_replay_json*(
  program: MorrowProgramPtr,
  transcriptJson: MorrowStr,
  outReportJson: ptr MorrowBufferPtr
): MorrowStatus
proc morrow_last_error*(): MorrowStr
proc morrow_program_free*(program: MorrowProgramPtr)

# Diagnostics
proc morrow_diagnostics_count*(diags: MorrowDiagnosticsPtr): csize_t
proc morrow_diagnostics_json*(diags: MorrowDiagnosticsPtr): MorrowStr
proc morrow_diagnostics_free*(diags: MorrowDiagnosticsPtr)

# Host callbacks & linking
proc morrow_call_charge_fuel*(call: MorrowCallPtr, amount: uint64): MorrowStatus
proc morrow_call_set_error*(call: MorrowCallPtr, message: MorrowStr)

proc morrow_linker_new*(): MorrowLinkerPtr
proc morrow_linker_bind*(
  linker: MorrowLinkerPtr,
  qualifiedName: MorrowStr,
  fn: MorrowHostFn,
  userdata: pointer,
  dropUserdata: MorrowDropFn
): MorrowStatus
proc morrow_linker_defer*(
  linker: MorrowLinkerPtr,
  qualifiedName: MorrowStr
): MorrowStatus
proc morrow_linker_instantiate*(
  linker: MorrowLinkerPtr,
  program: MorrowProgramPtr,
  outInstance: ptr MorrowInstancePtr
): MorrowStatus
proc morrow_linker_free*(linker: MorrowLinkerPtr)
proc morrow_instance_free*(instance: MorrowInstancePtr)

# Virtual machine execution
proc morrow_vm_new*(): MorrowVmPtr
proc morrow_vm_set_recording*(vm: MorrowVmPtr, enabled: bool): MorrowStatus
proc morrow_vm_take_transcript_json*(vm: MorrowVmPtr, outJson: ptr MorrowBufferPtr): MorrowStatus
proc morrow_vm_call*(
  vm: MorrowVmPtr,
  instance: MorrowInstancePtr,
  exportName: MorrowStr,
  args: MorrowValuePtrArray,
  argc: csize_t,
  limits: ptr MorrowLimits,
  outResult: ptr MorrowValuePtr,
  outTrap: ptr MorrowTrapPtr,
  outStats: ptr MorrowStats
): MorrowStatus
proc morrow_vm_start*(
  vm: MorrowVmPtr,
  instance: MorrowInstancePtr,
  exportName: MorrowStr,
  args: MorrowValuePtrArray,
  argc: csize_t,
  limits: ptr MorrowLimits,
  outTrap: ptr MorrowTrapPtr
): MorrowStatus
proc morrow_vm_resume*(
  vm: MorrowVmPtr,
  sliceFuel: uint64,
  outKind: ptr MorrowStepKind,
  outResult: ptr MorrowValuePtr,
  outTrap: ptr MorrowTrapPtr,
  outStats: ptr MorrowStats
): MorrowStatus
proc morrow_vm_pending_call*(
  vm: MorrowVmPtr,
  outName: ptr MorrowStr,
  outArgs: ptr MorrowValuePtrArray,
  outArgc: ptr csize_t
): MorrowStatus
proc morrow_vm_provide*(
  vm: MorrowVmPtr,
  reply: MorrowValuePtr,
  hostFuel: uint64
): MorrowStatus
proc morrow_vm_provide_error*(
  vm: MorrowVmPtr,
  message: MorrowStr
): MorrowStatus
proc morrow_vm_cancel*(vm: MorrowVmPtr)
proc morrow_vm_free*(vm: MorrowVmPtr)

# Trap inspection
proc morrow_trap_kind_get*(trap: MorrowTrapPtr): MorrowTrapKind
proc morrow_trap_message*(trap: MorrowTrapPtr): MorrowStr
proc morrow_trap_json*(trap: MorrowTrapPtr): MorrowStr
proc morrow_trap_stats*(trap: MorrowTrapPtr): MorrowStats
proc morrow_trap_free*(trap: MorrowTrapPtr)

# Values (owned trees on host side)
proc morrow_value_unit*(): MorrowValuePtr
proc morrow_value_bool*(v: bool): MorrowValuePtr
proc morrow_value_int*(v: int64): MorrowValuePtr
proc morrow_value_float*(v: cdouble, outVal: ptr MorrowValuePtr): MorrowStatus
proc morrow_value_string*(s: MorrowStr, outVal: ptr MorrowValuePtr): MorrowStatus

proc morrow_value_list_new*(): MorrowValuePtr
proc morrow_value_list_push*(list: MorrowValuePtr, elem: MorrowValuePtr): MorrowStatus

proc morrow_value_map_new*(): MorrowValuePtr
proc morrow_value_map_insert_int*(map: MorrowValuePtr, key: int64, val: MorrowValuePtr): MorrowStatus
proc morrow_value_map_insert_str*(map: MorrowValuePtr, key: MorrowStr, val: MorrowValuePtr): MorrowStatus

proc morrow_value_record_new*(
  typeName: MorrowStr,
  fields: MorrowValuePtrArray,
  fieldCount: csize_t,
  outVal: ptr MorrowValuePtr
): MorrowStatus

proc morrow_value_variant_new*(
  typeName: MorrowStr,
  variantName: MorrowStr,
  fields: MorrowValuePtrArray,
  fieldCount: csize_t,
  outVal: ptr MorrowValuePtr
): MorrowStatus

# Value inspection (borrowed views)
proc morrow_value_kind_get*(val: MorrowValuePtr): MorrowValueKind
proc morrow_value_as_bool*(val: MorrowValuePtr, outVal: ptr bool): MorrowStatus
proc morrow_value_as_int*(val: MorrowValuePtr, outVal: ptr int64): MorrowStatus
proc morrow_value_as_float*(val: MorrowValuePtr, outVal: ptr cdouble): MorrowStatus
proc morrow_value_as_str*(val: MorrowValuePtr, outVal: ptr MorrowStr): MorrowStatus
proc morrow_value_len*(val: MorrowValuePtr): csize_t
proc morrow_value_list_get*(val: MorrowValuePtr, index: csize_t): MorrowValuePtr
proc morrow_value_field_get*(val: MorrowValuePtr, index: csize_t): MorrowValuePtr
proc morrow_value_map_entry*(
  val: MorrowValuePtr,
  index: csize_t,
  outKeyKind: ptr MorrowValueKind,
  outIntKey: ptr int64,
  outStrKey: ptr MorrowStr,
  outValue: ptr MorrowValuePtr
): MorrowStatus
proc morrow_value_type_name*(val: MorrowValuePtr, outVal: ptr MorrowStr): MorrowStatus
proc morrow_value_variant_name*(val: MorrowValuePtr, outVal: ptr MorrowStr): MorrowStatus
proc morrow_value_format_canonical*(val: MorrowValuePtr, outBuf: ptr MorrowBufferPtr): MorrowStatus
proc morrow_value_free*(val: MorrowValuePtr)

{.pop.}
