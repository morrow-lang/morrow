# frozen_string_literal: true

require "fiddle"
require "rbconfig"

module Morrow
  ABI_VERSION = 1

  # Low-level bindings to libmorrow_ffi over Ruby's stdlib Fiddle and the
  # libffi symbols already linked into the process by Fiddle.
  module ABI
    FFI_TYPE_STRUCT = 13

    def self.default_library_names
      case RbConfig::CONFIG["host_os"]
      when /darwin/i
        ["libmorrow_ffi.dylib"]
      when /mswin|mingw|cygwin/i
        ["morrow_ffi.dll"]
      else
        ["libmorrow_ffi.so"]
      end
    end

    def self.load_library
      env = ENV["MORROW_LIB"]
      return Fiddle.dlopen(env) if env && !env.empty?

      names = default_library_names
      repo_root = File.expand_path("../../..", __dir__)
      candidates = []
      names.each do |name|
        candidates << File.join(repo_root, "target", "debug", name)
        candidates << File.join(Dir.pwd, "target", "debug", name)
        candidates << File.join(__dir__, name)
      end
      candidates.concat(names)
      candidates.uniq!

      errors = []
      candidates.each do |path|
        next if path.include?(File::SEPARATOR) && !File.exist?(path)

        begin
          return Fiddle.dlopen(path)
        rescue Fiddle::DLError => e
          errors << "#{path}: #{e.message}"
        end
      end

      detail = errors.empty? ? "" : " (#{errors.join('; ')})"
      raise LoadError,
            "could not load the Morrow shared library; build it with " \
            "`cargo build -p morrow-ffi` and set MORROW_LIB to its path#{detail}"
    end

    def self.load_libffi
      handles = [Fiddle.dlopen(nil)]
      %w[libffi.so.8 libffi.so.7 libffi.so.6 libffi.so libffi.dylib].each do |name|
        handles << Fiddle.dlopen(name)
      rescue Fiddle::DLError
        next
      end
      handles.each do |h|
        begin
          h["ffi_prep_cif"]
          h["ffi_call"]
          return h
        rescue Fiddle::DLError
          next
        end
      end
      raise LoadError, "could not locate libffi symbols (ffi_prep_cif/ffi_call)"
    end

    # Prepares and invokes libffi CIFs for C functions that pass or return
    # structs by value (morrow_str, morrow_bytes, morrow_stats).
    module LibFFI
      PTR_SIZE = Fiddle::SIZEOF_VOIDP
      PTR_PACK = PTR_SIZE == 8 ? "Q" : "L"
      SIZE_PACK = Fiddle::SIZEOF_SIZE_T == 8 ? "Q" : "L"
      SLICE_SIZE = PTR_SIZE + Fiddle::SIZEOF_SIZE_T
      SLICE_PACK = "#{PTR_PACK}#{SIZE_PACK}"
      STATS_SIZE = 16
      STATS_PACK = "QQ"

      HANDLE = ABI.load_libffi

      PREP_CIF = Fiddle::Function.new(
        HANDLE["ffi_prep_cif"],
        [Fiddle::TYPE_VOIDP, Fiddle::TYPE_INT, Fiddle::TYPE_UINT, Fiddle::TYPE_VOIDP, Fiddle::TYPE_VOIDP],
        Fiddle::TYPE_INT
      )
      CALL_FN = Fiddle::Function.new(
        HANDLE["ffi_call"],
        [Fiddle::TYPE_VOIDP, Fiddle::TYPE_VOIDP, Fiddle::TYPE_VOIDP, Fiddle::TYPE_VOIDP],
        Fiddle::TYPE_VOID
      )

      T_VOID = HANDLE["ffi_type_void"]
      T_UINT8 = HANDLE["ffi_type_uint8"]
      T_SINT32 = HANDLE["ffi_type_sint32"]
      T_UINT32 = HANDLE["ffi_type_uint32"]
      T_SINT64 = HANDLE["ffi_type_sint64"]
      T_UINT64 = HANDLE["ffi_type_uint64"]
      T_DOUBLE = HANDLE["ffi_type_double"]
      T_POINTER = HANDLE["ffi_type_pointer"]
      T_SIZE = Fiddle::SIZEOF_SIZE_T == 8 ? T_UINT64 : T_UINT32

      def self.make_struct_type(field_types)
        elems = Fiddle::Pointer.malloc((field_types.length + 1) * PTR_SIZE, Fiddle::RUBY_FREE)
        elems[0, (field_types.length + 1) * PTR_SIZE] = (field_types + [0]).pack("#{PTR_PACK}*")

        # struct _ffi_type { size_t size; unsigned short alignment; unsigned short type; ffi_type **elements; }
        if PTR_SIZE == 8
          st = Fiddle::Pointer.malloc(24, Fiddle::RUBY_FREE)
          st[0, 24] = [0, 0, FFI_TYPE_STRUCT, elems.to_i].pack("QSSx4Q")
        else
          st = Fiddle::Pointer.malloc(12, Fiddle::RUBY_FREE)
          st[0, 12] = [0, 0, FFI_TYPE_STRUCT, elems.to_i].pack("LSSL")
        end
        [st, elems]
      end

      # Keep element arrays referenced in constants so Ruby GC never frees them.
      T_MORROW_STR, STR_ELEMS = make_struct_type([T_POINTER, T_SIZE])
      T_MORROW_BYTES, BYTES_ELEMS = make_struct_type([T_POINTER, T_SIZE])
      T_MORROW_STATS, STATS_ELEMS = make_struct_type([T_UINT64, T_UINT64])

      TYPE_MAP = {
        void: T_VOID,
        bool: T_UINT8,
        int: T_SINT32,
        uint32: T_UINT32,
        int64: T_SINT64,
        uint64: T_UINT64,
        size_t: T_SIZE,
        double: T_DOUBLE,
        ptr: T_POINTER,
        morrow_str: T_MORROW_STR.to_i,
        morrow_bytes: T_MORROW_BYTES.to_i,
        morrow_stats: T_MORROW_STATS.to_i
      }.freeze

      # A prepared libffi call wrapper.
      class Call
        def initialize(sym_addr, arg_kinds, ret_kind)
          @sym = Fiddle::Pointer.new(sym_addr)
          @arg_kinds = arg_kinds
          @ret_kind = ret_kind
          @cif = Fiddle::Pointer.malloc(128, Fiddle::RUBY_FREE)

          if arg_kinds.empty?
            @arg_types = Fiddle::Pointer.new(0)
          else
            @arg_types = Fiddle::Pointer.malloc(arg_kinds.length * PTR_SIZE, Fiddle::RUBY_FREE)
            @arg_types[0, arg_kinds.length * PTR_SIZE] =
              arg_kinds.map { |k| TYPE_MAP.fetch(k) }.pack("#{PTR_PACK}*")
          end

          rc = PREP_CIF.call(
            @cif,
            Fiddle::Function::DEFAULT,
            arg_kinds.length,
            Fiddle::Pointer.new(TYPE_MAP.fetch(ret_kind)),
            @arg_types
          )
          raise LoadError, "ffi_prep_cif failed with code #{rc}" unless rc == 0
        end

        def call(*args)
          if args.length != @arg_kinds.length
            raise ArgumentError, "expected #{@arg_kinds.length} args, got #{args.length}"
          end

          # Keep string buffers alive until ffi_call returns.
          keep_alive = []
          encoded = []
          @arg_kinds.each_with_index do |kind, idx|
            val = args[idx]
            buf = encode_arg(kind, val, keep_alive)
            encoded << buf
          end

          if encoded.empty?
            avalues = Fiddle::Pointer.new(0)
          else
            avalues = Fiddle::Pointer.malloc(encoded.length * PTR_SIZE, Fiddle::RUBY_FREE)
            avalues[0, encoded.length * PTR_SIZE] = encoded.map(&:to_i).pack("#{PTR_PACK}*")
          end

          rvalue = Fiddle::Pointer.malloc(return_buf_size(@ret_kind), Fiddle::RUBY_FREE)
          CALL_FN.call(@cif, @sym, rvalue, avalues)
          decode_return(@ret_kind, rvalue)
        ensure
          # Reference keep_alive after ffi_call so GC cannot reclaim backing strings early.
          keep_alive&.clear
        end

        private

        def encode_arg(kind, val, keep_alive)
          case kind
          when :ptr
            addr = val.is_a?(Fiddle::Pointer) ? val.to_i : (val || 0).to_i
            alloc_packed([addr].pack(PTR_PACK))
          when :size_t
            alloc_packed([val.to_i].pack(SIZE_PACK))
          when :uint64
            alloc_packed([val.to_i].pack("Q"))
          when :int64
            alloc_packed([val.to_i].pack("q"))
          when :int
            alloc_packed([val.to_i].pack("l"))
          when :uint32
            alloc_packed([val.to_i].pack("L"))
          when :bool
            alloc_packed([val ? 1 : 0].pack("C"))
          when :double
            alloc_packed([val.to_f].pack("d"))
          when :morrow_str
            bytes = val.is_a?(String) ? val : val.to_s
            keep_alive << bytes
            ptr = bytes.bytesize == 0 ? 0 : Fiddle::Pointer[bytes].to_i
            alloc_packed([ptr, bytes.bytesize].pack(SLICE_PACK))
          else
            raise ArgumentError, "unsupported libffi arg kind: #{kind}"
          end
        end

        def alloc_packed(str)
          p = Fiddle::Pointer.malloc(str.bytesize, Fiddle::RUBY_FREE)
          p[0, str.bytesize] = str
          p
        end

        def return_buf_size(kind)
          case kind
          when :morrow_str, :morrow_bytes
            SLICE_SIZE
          when :morrow_stats
            STATS_SIZE
          else
            16
          end
        end

        def decode_return(kind, rvalue)
          case kind
          when :void
            nil
          when :int
            rvalue[0, 4].unpack1("l")
          when :uint32
            rvalue[0, 4].unpack1("L")
          when :uint64
            rvalue[0, 8].unpack1("Q")
          when :size_t
            rvalue[0, Fiddle::SIZEOF_SIZE_T].unpack1(SIZE_PACK)
          when :ptr
            rvalue[0, PTR_SIZE].unpack1(PTR_PACK)
          when :morrow_str
            ptr, len = rvalue[0, SLICE_SIZE].unpack(SLICE_PACK)
            return +"".encode(Encoding::UTF_8) if ptr == 0 || len == 0

            Fiddle::Pointer.new(ptr)[0, len].force_encoding(Encoding::UTF_8)
          when :morrow_bytes
            ptr, len = rvalue[0, SLICE_SIZE].unpack(SLICE_PACK)
            return (+"").b if ptr == 0 || len == 0

            Fiddle::Pointer.new(ptr)[0, len].b
          when :morrow_stats
            rvalue[0, STATS_SIZE].unpack(STATS_PACK)
          else
            raise ArgumentError, "unsupported libffi return kind: #{kind}"
          end
        end
      end
    end

    LIB = load_library

    def self.bind_fn(name, args, ret)
      Fiddle::Function.new(LIB[name], args, ret)
    end

    def self.bind_ffi(name, arg_kinds, ret_kind)
      LibFFI::Call.new(LIB[name], arg_kinds, ret_kind)
    end

    P = Fiddle::TYPE_VOIDP
    I = Fiddle::TYPE_INT
    U32 = Fiddle::TYPE_UINT32_T
    I64 = Fiddle::TYPE_INT64_T
    U64 = Fiddle::TYPE_UINT64_T
    SZ = Fiddle::TYPE_SIZE_T
    DBL = Fiddle::TYPE_DOUBLE
    U8 = Fiddle::TYPE_UINT8_T
    V = Fiddle::TYPE_VOID

    # ABI version
    MORROW_ABI_VERSION = bind_fn("morrow_abi_version", [], U32)

    # Buffers
    MORROW_BUFFER_BYTES = bind_ffi("morrow_buffer_bytes", [:ptr], :morrow_bytes)
    MORROW_BUFFER_FREE = bind_fn("morrow_buffer_free", [P], V)

    # Sources & compilation
    MORROW_SOURCES_NEW = bind_fn("morrow_sources_new", [], P)
    MORROW_SOURCES_ADD = bind_ffi("morrow_sources_add", [:ptr, :morrow_str, :morrow_str], :int)
    MORROW_SOURCES_FREE = bind_fn("morrow_sources_free", [P], V)
    MORROW_COMPILE = bind_ffi("morrow_compile", [:ptr, :morrow_str, :ptr, :ptr], :int)

    MORROW_PROGRAM_LOAD = bind_fn("morrow_program_load", [P, SZ, P], I)
    MORROW_PROGRAM_ENCODE = bind_fn("morrow_program_encode", [P, P], I)
    MORROW_PROGRAM_LOGICAL_SIZE = bind_fn("morrow_program_logical_size", [P], U64)
    MORROW_PROGRAM_SCHEMA_JSON = bind_fn("morrow_program_schema_json", [P, P], I)
    MORROW_PROGRAM_REACHES_JSON = bind_ffi("morrow_program_reaches_json", [:ptr, :morrow_str, :ptr], :int)
    MORROW_REPLAY_JSON = bind_ffi("morrow_replay_json", [:ptr, :morrow_str, :ptr], :int)
    MORROW_LAST_ERROR = bind_ffi("morrow_last_error", [], :morrow_str)
    MORROW_PROGRAM_FREE = bind_fn("morrow_program_free", [P], V)

    # Diagnostics
    MORROW_DIAGNOSTICS_COUNT = bind_fn("morrow_diagnostics_count", [P], SZ)
    MORROW_DIAGNOSTICS_JSON = bind_ffi("morrow_diagnostics_json", [:ptr], :morrow_str)
    MORROW_DIAGNOSTICS_FREE = bind_fn("morrow_diagnostics_free", [P], V)

    # Linking (deferred host calls only; no C callbacks used)
    MORROW_LINKER_NEW = bind_fn("morrow_linker_new", [], P)
    MORROW_LINKER_DEFER = bind_ffi("morrow_linker_defer", [:ptr, :morrow_str], :int)
    MORROW_LINKER_INSTANTIATE = bind_fn("morrow_linker_instantiate", [P, P, P], I)
    MORROW_LINKER_FREE = bind_fn("morrow_linker_free", [P], V)
    MORROW_INSTANCE_FREE = bind_fn("morrow_instance_free", [P], V)

    # Virtual machine
    MORROW_VM_NEW = bind_fn("morrow_vm_new", [], P)
    MORROW_VM_SET_RECORDING = bind_fn("morrow_vm_set_recording", [P, U8], I)
    MORROW_VM_TAKE_TRANSCRIPT_JSON = bind_fn("morrow_vm_take_transcript_json", [P, P], I)
    MORROW_VM_CALL = bind_ffi(
      "morrow_vm_call",
      [:ptr, :ptr, :morrow_str, :ptr, :size_t, :ptr, :ptr, :ptr, :ptr],
      :int
    )
    MORROW_VM_START = bind_ffi(
      "morrow_vm_start",
      [:ptr, :ptr, :morrow_str, :ptr, :size_t, :ptr, :ptr],
      :int
    )
    MORROW_VM_RESUME = bind_fn("morrow_vm_resume", [P, U64, P, P, P, P], I)
    MORROW_VM_PENDING_CALL = bind_fn("morrow_vm_pending_call", [P, P, P, P], I)
    MORROW_VM_PROVIDE = bind_fn("morrow_vm_provide", [P, P, U64], I)
    MORROW_VM_PROVIDE_ERROR = bind_ffi("morrow_vm_provide_error", [:ptr, :morrow_str], :int)
    MORROW_VM_CANCEL = bind_fn("morrow_vm_cancel", [P], V)
    MORROW_VM_FREE = bind_fn("morrow_vm_free", [P], V)

    # Traps
    MORROW_TRAP_KIND_GET = bind_fn("morrow_trap_kind_get", [P], I)
    MORROW_TRAP_MESSAGE = bind_ffi("morrow_trap_message", [:ptr], :morrow_str)
    MORROW_TRAP_JSON = bind_ffi("morrow_trap_json", [:ptr], :morrow_str)
    MORROW_TRAP_STATS = bind_ffi("morrow_trap_stats", [:ptr], :morrow_stats)
    MORROW_TRAP_FREE = bind_fn("morrow_trap_free", [P], V)

    # Values (construction)
    MORROW_VALUE_UNIT = bind_fn("morrow_value_unit", [], P)
    MORROW_VALUE_BOOL = bind_fn("morrow_value_bool", [U8], P)
    MORROW_VALUE_INT = bind_fn("morrow_value_int", [I64], P)
    MORROW_VALUE_FLOAT = bind_fn("morrow_value_float", [DBL, P], I)
    MORROW_VALUE_STRING = bind_ffi("morrow_value_string", [:morrow_str, :ptr], :int)
    MORROW_VALUE_LIST_NEW = bind_fn("morrow_value_list_new", [], P)
    MORROW_VALUE_LIST_PUSH = bind_fn("morrow_value_list_push", [P, P], I)
    MORROW_VALUE_MAP_NEW = bind_fn("morrow_value_map_new", [], P)
    MORROW_VALUE_MAP_INSERT_INT = bind_fn("morrow_value_map_insert_int", [P, I64, P], I)
    MORROW_VALUE_MAP_INSERT_STR = bind_ffi("morrow_value_map_insert_str", [:ptr, :morrow_str, :ptr], :int)
    MORROW_VALUE_RECORD_NEW = bind_ffi("morrow_value_record_new", [:morrow_str, :ptr, :size_t, :ptr], :int)
    MORROW_VALUE_VARIANT_NEW = bind_ffi(
      "morrow_value_variant_new",
      [:morrow_str, :morrow_str, :ptr, :size_t, :ptr],
      :int
    )

    # Values (inspection)
    MORROW_VALUE_KIND_GET = bind_fn("morrow_value_kind_get", [P], I)
    MORROW_VALUE_AS_BOOL = bind_fn("morrow_value_as_bool", [P, P], I)
    MORROW_VALUE_AS_INT = bind_fn("morrow_value_as_int", [P, P], I)
    MORROW_VALUE_AS_FLOAT = bind_fn("morrow_value_as_float", [P, P], I)
    MORROW_VALUE_AS_STR = bind_fn("morrow_value_as_str", [P, P], I)
    MORROW_VALUE_LEN = bind_fn("morrow_value_len", [P], SZ)
    MORROW_VALUE_LIST_GET = bind_fn("morrow_value_list_get", [P, SZ], P)
    MORROW_VALUE_FIELD_GET = bind_fn("morrow_value_field_get", [P, SZ], P)
    MORROW_VALUE_MAP_ENTRY = bind_fn("morrow_value_map_entry", [P, SZ, P, P, P, P], I)
    MORROW_VALUE_TYPE_NAME = bind_fn("morrow_value_type_name", [P, P], I)
    MORROW_VALUE_VARIANT_NAME = bind_fn("morrow_value_variant_name", [P, P], I)
    MORROW_VALUE_FORMAT_CANONICAL = bind_fn("morrow_value_format_canonical", [P, P], I)
    MORROW_VALUE_FREE = bind_fn("morrow_value_free", [P], V)

    # Helpers for out-parameters and reading C slices.
    def self.alloc_ptr_slot
      Fiddle::Pointer.malloc(LibFFI::PTR_SIZE, Fiddle::RUBY_FREE)
    end

    def self.read_ptr(slot)
      slot[0, LibFFI::PTR_SIZE].unpack1(LibFFI::PTR_PACK)
    end

    def self.read_str_slot(slot)
      ptr, len = slot[0, LibFFI::SLICE_SIZE].unpack(LibFFI::SLICE_PACK)
      return +"".encode(Encoding::UTF_8) if ptr == 0 || len == 0

      Fiddle::Pointer.new(ptr)[0, len].force_encoding(Encoding::UTF_8)
    end

    def self.pack_ptr_array(ptrs)
      return Fiddle::Pointer.new(0) if ptrs.empty?

      buf = Fiddle::Pointer.malloc(ptrs.length * LibFFI::PTR_SIZE, Fiddle::RUBY_FREE)
      buf[0, ptrs.length * LibFFI::PTR_SIZE] = ptrs.pack("#{LibFFI::PTR_PACK}*")
      buf
    end

    def self.take_buffer(buf_ptr)
      return (+"").b if buf_ptr.nil? || buf_ptr == 0

      begin
        MORROW_BUFFER_BYTES.call(buf_ptr)
      ensure
        MORROW_BUFFER_FREE.call(Fiddle::Pointer.new(buf_ptr))
      end
    end

    FOUND_VERSION = MORROW_ABI_VERSION.call
    if FOUND_VERSION != ABI_VERSION
      raise LoadError,
            "Morrow ABI version mismatch: this binding needs #{ABI_VERSION}, " \
            "the loaded library reports #{FOUND_VERSION}"
    end
  end
end
