module Morrow
  ABI_VERSION = 1_u32

  lib LibMorrowDL
    RTLD_LAZY = 0x0001
    fun dlopen(filename : LibC::Char*, flag : LibC::Int) : Void*
    fun dlsym(handle : Void*, symbol : LibC::Char*) : Void*
    fun dlerror : LibC::Char*
  end

  # C99 ABI definitions matching c/include/morrow.h (ABI version 1).
  lib LibMorrow
    enum Status : Int32
      Ok          =   0
      InvalidArg  =   1
      Compile     =   2
      Link        =   3
      Trap        =   4
      Type        =   5
      NotFound    =   6
      Reentrant   =   7
      BadBytecode =   8
      Utf8        =   9
      NonFinite   =  10
      BadState    =  11
      Checkpoint  =  12
      Internal    = 255
    end

    enum TrapKind : Int32
      None              =  0
      OutOfFuel         =  1
      OutOfMemory       =  2
      CallDepthExceeded =  3
      IntegerOverflow   =  4
      DivisionByZero    =  5
      FloatNotFinite    =  6
      IndexOutOfBounds  =  7
      KeyNotFound       =  8
      HostError         =  9
      HostTypeMismatch  = 10
      BadBytecode       = 11
      AssertionFailed   = 12
    end

    enum StepKind : Int32
      Done     = 0
      Yielded  = 1
      HostCall = 2
    end

    enum ValueKind : Int32
      Unit    = 0
      Bool    = 1
      Int     = 2
      Float   = 3
      String  = 4
      List    = 5
      Map     = 6
      Record  = 7
      Variant = 8
    end

    struct MorrowStr
      ptr : UInt8*
      len : LibC::SizeT
    end

    struct MorrowBytes
      ptr : UInt8*
      len : LibC::SizeT
    end

    struct MorrowLimits
      fuel : UInt64
      memory_bytes : UInt64
      call_depth : UInt32
    end

    struct MorrowStats
      fuel_used : UInt64
      mem_peak : UInt64
    end

    # Function pointer signatures (all C calling convention).
    alias AbiVersionFn = -> UInt32
    alias BufferBytesFn = Void* -> MorrowBytes
    alias FreeFn = Void* -> Void

    alias SourcesNewFn = -> Void*
    alias SourcesAddFn = Void*, MorrowStr, MorrowStr -> Status
    alias CompileFn = Void*, MorrowStr, Void**, Void** -> Status

    alias ProgramLoadFn = UInt8*, LibC::SizeT, Void** -> Status
    alias ProgramEncodeFn = Void*, Void** -> Status
    alias ProgramLogicalSizeFn = Void* -> UInt64
    alias ProgramSchemaJsonFn = Void*, Void** -> Status
    alias ProgramReachesJsonFn = Void*, MorrowStr, Void** -> Status
    alias ReplayJsonFn = Void*, MorrowStr, Void** -> Status
    alias LastErrorFn = -> MorrowStr

    alias DiagnosticsCountFn = Void* -> LibC::SizeT
    alias DiagnosticsJsonFn = Void* -> MorrowStr

    alias LinkerNewFn = -> Void*
    alias LinkerDeferFn = Void*, MorrowStr -> Status
    alias LinkerInstantiateFn = Void*, Void*, Void** -> Status

    alias VmNewFn = -> Void*
    alias VmSetRecordingFn = Void*, UInt8 -> Status
    alias VmTakeTranscriptJsonFn = Void*, Void** -> Status
    alias VmStartFn = Void*, Void*, MorrowStr, Void**, LibC::SizeT, MorrowLimits*, Void** -> Status
    alias VmResumeFn = Void*, UInt64, StepKind*, Void**, Void**, MorrowStats* -> Status
    alias VmPendingCallFn = Void*, MorrowStr*, Void***, LibC::SizeT* -> Status
    alias VmProvideFn = Void*, Void*, UInt64 -> Status
    alias VmProvideErrorFn = Void*, MorrowStr -> Status
    alias VmCancelFn = Void* -> Void

    alias TrapKindGetFn = Void* -> TrapKind
    alias TrapMessageFn = Void* -> MorrowStr
    alias TrapJsonFn = Void* -> MorrowStr
    alias TrapStatsFn = Void* -> MorrowStats

    alias ValueUnitFn = -> Void*
    alias ValueBoolFn = UInt8 -> Void*
    alias ValueIntFn = Int64 -> Void*
    alias ValueFloatFn = Float64, Void** -> Status
    alias ValueStringFn = MorrowStr, Void** -> Status
    alias ValueListNewFn = -> Void*
    alias ValueListPushFn = Void*, Void* -> Status
    alias ValueMapNewFn = -> Void*
    alias ValueMapInsertIntFn = Void*, Int64, Void* -> Status
    alias ValueMapInsertStrFn = Void*, MorrowStr, Void* -> Status
    alias ValueRecordNewFn = MorrowStr, Void**, LibC::SizeT, Void** -> Status
    alias ValueVariantNewFn = MorrowStr, MorrowStr, Void**, LibC::SizeT, Void** -> Status

    alias ValueKindGetFn = Void* -> ValueKind
    alias ValueAsBoolFn = Void*, UInt8* -> Status
    alias ValueAsIntFn = Void*, Int64* -> Status
    alias ValueAsFloatFn = Void*, Float64* -> Status
    alias ValueAsStrFn = Void*, MorrowStr* -> Status
    alias ValueLenFn = Void* -> LibC::SizeT
    alias ValueListGetFn = Void*, LibC::SizeT -> Void*
    alias ValueFieldGetFn = Void*, LibC::SizeT -> Void*
    alias ValueMapEntryFn = Void*, LibC::SizeT, ValueKind*, Int64*, MorrowStr*, Void** -> Status
    alias ValueTypeNameFn = Void*, MorrowStr* -> Status
    alias ValueVariantNameFn = Void*, MorrowStr* -> Status
    alias ValueFormatCanonicalFn = Void*, Void** -> Status
  end

  # Dynamic loader for libmorrow_ffi honoring MORROW_LIB and target/debug fallback.
  class NativeAPI
    getter abi_version : LibMorrow::AbiVersionFn
    getter buffer_bytes : LibMorrow::BufferBytesFn
    getter buffer_free : LibMorrow::FreeFn

    getter sources_new : LibMorrow::SourcesNewFn
    getter sources_add : LibMorrow::SourcesAddFn
    getter sources_free : LibMorrow::FreeFn
    getter compile : LibMorrow::CompileFn

    getter program_load : LibMorrow::ProgramLoadFn
    getter program_encode : LibMorrow::ProgramEncodeFn
    getter program_logical_size : LibMorrow::ProgramLogicalSizeFn
    getter program_schema_json : LibMorrow::ProgramSchemaJsonFn
    getter program_reaches_json : LibMorrow::ProgramReachesJsonFn
    getter replay_json : LibMorrow::ReplayJsonFn
    getter last_error : LibMorrow::LastErrorFn
    getter program_free : LibMorrow::FreeFn

    getter diagnostics_count : LibMorrow::DiagnosticsCountFn
    getter diagnostics_json : LibMorrow::DiagnosticsJsonFn
    getter diagnostics_free : LibMorrow::FreeFn

    getter linker_new : LibMorrow::LinkerNewFn
    getter linker_defer : LibMorrow::LinkerDeferFn
    getter linker_instantiate : LibMorrow::LinkerInstantiateFn
    getter linker_free : LibMorrow::FreeFn
    getter instance_free : LibMorrow::FreeFn

    getter vm_new : LibMorrow::VmNewFn
    getter vm_set_recording : LibMorrow::VmSetRecordingFn
    getter vm_take_transcript_json : LibMorrow::VmTakeTranscriptJsonFn
    getter vm_start : LibMorrow::VmStartFn
    getter vm_resume : LibMorrow::VmResumeFn
    getter vm_pending_call : LibMorrow::VmPendingCallFn
    getter vm_provide : LibMorrow::VmProvideFn
    getter vm_provide_error : LibMorrow::VmProvideErrorFn
    getter vm_cancel : LibMorrow::VmCancelFn
    getter vm_free : LibMorrow::FreeFn

    getter trap_kind_get : LibMorrow::TrapKindGetFn
    getter trap_message : LibMorrow::TrapMessageFn
    getter trap_json : LibMorrow::TrapJsonFn
    getter trap_stats : LibMorrow::TrapStatsFn
    getter trap_free : LibMorrow::FreeFn

    getter value_unit : LibMorrow::ValueUnitFn
    getter value_bool : LibMorrow::ValueBoolFn
    getter value_int : LibMorrow::ValueIntFn
    getter value_float : LibMorrow::ValueFloatFn
    getter value_string : LibMorrow::ValueStringFn
    getter value_list_new : LibMorrow::ValueListNewFn
    getter value_list_push : LibMorrow::ValueListPushFn
    getter value_map_new : LibMorrow::ValueMapNewFn
    getter value_map_insert_int : LibMorrow::ValueMapInsertIntFn
    getter value_map_insert_str : LibMorrow::ValueMapInsertStrFn
    getter value_record_new : LibMorrow::ValueRecordNewFn
    getter value_variant_new : LibMorrow::ValueVariantNewFn

    getter value_kind_get : LibMorrow::ValueKindGetFn
    getter value_as_bool : LibMorrow::ValueAsBoolFn
    getter value_as_int : LibMorrow::ValueAsIntFn
    getter value_as_float : LibMorrow::ValueAsFloatFn
    getter value_as_str : LibMorrow::ValueAsStrFn
    getter value_len : LibMorrow::ValueLenFn
    getter value_list_get : LibMorrow::ValueListGetFn
    getter value_field_get : LibMorrow::ValueFieldGetFn
    getter value_map_entry : LibMorrow::ValueMapEntryFn
    getter value_type_name : LibMorrow::ValueTypeNameFn
    getter value_variant_name : LibMorrow::ValueVariantNameFn
    getter value_format_canonical : LibMorrow::ValueFormatCanonicalFn
    getter value_free : LibMorrow::FreeFn

    @handle : Void*

    private def self.default_library_names : Array(String)
      {% if flag?(:darwin) %}
        ["libmorrow_ffi.dylib"]
      {% else %}
        ["libmorrow_ffi.so"]
      {% end %}
    end

    private def self.dlerror_string : String
      err = LibMorrowDL.dlerror
      err.null? ? "unknown dlopen error" : String.new(err)
    end

    protected def self.open_library : Void*
      if env = ENV["MORROW_LIB"]?
        unless env.empty?
          h = LibMorrowDL.dlopen(env, LibMorrowDL::RTLD_LAZY)
          raise "could not load MORROW_LIB=#{env}: #{dlerror_string}" if h.null?
          return h
        end
      end

      names = default_library_names
      repo_root = File.expand_path("../../..", __DIR__)
      candidates = [] of String
      names.each do |name|
        candidates << File.join(repo_root, "target", "debug", name)
        candidates << File.join(Dir.current, "target", "debug", name)
        candidates << File.join(__DIR__, name)
      end
      candidates.concat(names)
      candidates.uniq!

      errors = [] of String
      candidates.each do |path|
        next if path.includes?('/') && !File.exists?(path)

        h = LibMorrowDL.dlopen(path, LibMorrowDL::RTLD_LAZY)
        return h unless h.null?
        errors << "#{path}: #{dlerror_string}"
      end

      detail = errors.empty? ? "" : " (#{errors.join("; ")})"
      raise "could not load the Morrow shared library; build it with `cargo build -p morrow-ffi` and set MORROW_LIB to its path#{detail}"
    end

    private def sym(name : String) : Void*
      ptr = LibMorrowDL.dlsym(@handle, name)
      raise "missing symbol #{name} in libmorrow_ffi" if ptr.null?
      ptr
    end

    private macro load_fn(fn_type, c_name)
      {{fn_type}}.new(sym({{c_name}}), Pointer(Void).null)
    end

    def initialize
      @handle = NativeAPI.open_library

      @abi_version = load_fn(LibMorrow::AbiVersionFn, "morrow_abi_version")
      found = @abi_version.call
      if found != ABI_VERSION
        raise "Morrow ABI version mismatch: this binding needs #{ABI_VERSION}, the loaded library reports #{found}"
      end

      @buffer_bytes = load_fn(LibMorrow::BufferBytesFn, "morrow_buffer_bytes")
      @buffer_free = load_fn(LibMorrow::FreeFn, "morrow_buffer_free")

      @sources_new = load_fn(LibMorrow::SourcesNewFn, "morrow_sources_new")
      @sources_add = load_fn(LibMorrow::SourcesAddFn, "morrow_sources_add")
      @sources_free = load_fn(LibMorrow::FreeFn, "morrow_sources_free")
      @compile = load_fn(LibMorrow::CompileFn, "morrow_compile")

      @program_load = load_fn(LibMorrow::ProgramLoadFn, "morrow_program_load")
      @program_encode = load_fn(LibMorrow::ProgramEncodeFn, "morrow_program_encode")
      @program_logical_size = load_fn(LibMorrow::ProgramLogicalSizeFn, "morrow_program_logical_size")
      @program_schema_json = load_fn(LibMorrow::ProgramSchemaJsonFn, "morrow_program_schema_json")
      @program_reaches_json = load_fn(LibMorrow::ProgramReachesJsonFn, "morrow_program_reaches_json")
      @replay_json = load_fn(LibMorrow::ReplayJsonFn, "morrow_replay_json")
      @last_error = load_fn(LibMorrow::LastErrorFn, "morrow_last_error")
      @program_free = load_fn(LibMorrow::FreeFn, "morrow_program_free")

      @diagnostics_count = load_fn(LibMorrow::DiagnosticsCountFn, "morrow_diagnostics_count")
      @diagnostics_json = load_fn(LibMorrow::DiagnosticsJsonFn, "morrow_diagnostics_json")
      @diagnostics_free = load_fn(LibMorrow::FreeFn, "morrow_diagnostics_free")

      @linker_new = load_fn(LibMorrow::LinkerNewFn, "morrow_linker_new")
      @linker_defer = load_fn(LibMorrow::LinkerDeferFn, "morrow_linker_defer")
      @linker_instantiate = load_fn(LibMorrow::LinkerInstantiateFn, "morrow_linker_instantiate")
      @linker_free = load_fn(LibMorrow::FreeFn, "morrow_linker_free")
      @instance_free = load_fn(LibMorrow::FreeFn, "morrow_instance_free")

      @vm_new = load_fn(LibMorrow::VmNewFn, "morrow_vm_new")
      @vm_set_recording = load_fn(LibMorrow::VmSetRecordingFn, "morrow_vm_set_recording")
      @vm_take_transcript_json = load_fn(LibMorrow::VmTakeTranscriptJsonFn, "morrow_vm_take_transcript_json")
      @vm_start = load_fn(LibMorrow::VmStartFn, "morrow_vm_start")
      @vm_resume = load_fn(LibMorrow::VmResumeFn, "morrow_vm_resume")
      @vm_pending_call = load_fn(LibMorrow::VmPendingCallFn, "morrow_vm_pending_call")
      @vm_provide = load_fn(LibMorrow::VmProvideFn, "morrow_vm_provide")
      @vm_provide_error = load_fn(LibMorrow::VmProvideErrorFn, "morrow_vm_provide_error")
      @vm_cancel = load_fn(LibMorrow::VmCancelFn, "morrow_vm_cancel")
      @vm_free = load_fn(LibMorrow::FreeFn, "morrow_vm_free")

      @trap_kind_get = load_fn(LibMorrow::TrapKindGetFn, "morrow_trap_kind_get")
      @trap_message = load_fn(LibMorrow::TrapMessageFn, "morrow_trap_message")
      @trap_json = load_fn(LibMorrow::TrapJsonFn, "morrow_trap_json")
      @trap_stats = load_fn(LibMorrow::TrapStatsFn, "morrow_trap_stats")
      @trap_free = load_fn(LibMorrow::FreeFn, "morrow_trap_free")

      @value_unit = load_fn(LibMorrow::ValueUnitFn, "morrow_value_unit")
      @value_bool = load_fn(LibMorrow::ValueBoolFn, "morrow_value_bool")
      @value_int = load_fn(LibMorrow::ValueIntFn, "morrow_value_int")
      @value_float = load_fn(LibMorrow::ValueFloatFn, "morrow_value_float")
      @value_string = load_fn(LibMorrow::ValueStringFn, "morrow_value_string")
      @value_list_new = load_fn(LibMorrow::ValueListNewFn, "morrow_value_list_new")
      @value_list_push = load_fn(LibMorrow::ValueListPushFn, "morrow_value_list_push")
      @value_map_new = load_fn(LibMorrow::ValueMapNewFn, "morrow_value_map_new")
      @value_map_insert_int = load_fn(LibMorrow::ValueMapInsertIntFn, "morrow_value_map_insert_int")
      @value_map_insert_str = load_fn(LibMorrow::ValueMapInsertStrFn, "morrow_value_map_insert_str")
      @value_record_new = load_fn(LibMorrow::ValueRecordNewFn, "morrow_value_record_new")
      @value_variant_new = load_fn(LibMorrow::ValueVariantNewFn, "morrow_value_variant_new")

      @value_kind_get = load_fn(LibMorrow::ValueKindGetFn, "morrow_value_kind_get")
      @value_as_bool = load_fn(LibMorrow::ValueAsBoolFn, "morrow_value_as_bool")
      @value_as_int = load_fn(LibMorrow::ValueAsIntFn, "morrow_value_as_int")
      @value_as_float = load_fn(LibMorrow::ValueAsFloatFn, "morrow_value_as_float")
      @value_as_str = load_fn(LibMorrow::ValueAsStrFn, "morrow_value_as_str")
      @value_len = load_fn(LibMorrow::ValueLenFn, "morrow_value_len")
      @value_list_get = load_fn(LibMorrow::ValueListGetFn, "morrow_value_list_get")
      @value_field_get = load_fn(LibMorrow::ValueFieldGetFn, "morrow_value_field_get")
      @value_map_entry = load_fn(LibMorrow::ValueMapEntryFn, "morrow_value_map_entry")
      @value_type_name = load_fn(LibMorrow::ValueTypeNameFn, "morrow_value_type_name")
      @value_variant_name = load_fn(LibMorrow::ValueVariantNameFn, "morrow_value_variant_name")
      @value_format_canonical = load_fn(LibMorrow::ValueFormatCanonicalFn, "morrow_value_format_canonical")
      @value_free = load_fn(LibMorrow::FreeFn, "morrow_value_free")
    end

    def self.instance : NativeAPI
      @@instance ||= new
    end

    def to_str(text : String) : LibMorrow::MorrowStr
      return LibMorrow::MorrowStr.new(ptr: Pointer(UInt8).null, len: 0) if text.bytesize == 0
      LibMorrow::MorrowStr.new(ptr: text.to_unsafe, len: LibC::SizeT.new(text.bytesize))
    end

    def to_str(bytes : Bytes) : LibMorrow::MorrowStr
      return LibMorrow::MorrowStr.new(ptr: Pointer(UInt8).null, len: 0) if bytes.empty?
      LibMorrow::MorrowStr.new(ptr: bytes.to_unsafe, len: LibC::SizeT.new(bytes.size))
    end

    def from_str(s : LibMorrow::MorrowStr) : String
      return "" if s.ptr.null? || s.len == 0
      String.new(s.ptr, s.len)
    end

    def take_buffer_bytes(buf : Void*) : Bytes
      return Bytes.empty if buf.null?
      begin
        view = @buffer_bytes.call(buf)
        return Bytes.empty if view.ptr.null? || view.len == 0
        result = Bytes.new(view.len)
        result.copy_from(view.ptr, view.len)
        result
      ensure
        @buffer_free.call(buf)
      end
    end

    def take_buffer_string(buf : Void*) : String
      bytes = take_buffer_bytes(buf)
      String.new(bytes)
    end
  end
end
