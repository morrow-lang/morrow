require "json"
require "./morrow/lib_morrow"
require "./morrow/errors"
require "./morrow/value"

module Morrow
  UNLIMITED_SLICE = UInt64::MAX

  alias HostFn = Proc(Array(Value), Value)

  def self.abi_version : UInt32
    NativeAPI.instance.abi_version.call
  end

  struct Limits
    getter fuel : UInt64
    getter memory_bytes : UInt64
    getter call_depth : UInt32

    def initialize(
      @fuel : UInt64 = 100_000_u64,
      @memory_bytes : UInt64 = 1024_u64 * 1024_u64,
      @call_depth : UInt32 = 64_u32
    )
    end

    protected def to_c : LibMorrow::MorrowLimits
      LibMorrow::MorrowLimits.new(fuel: @fuel, memory_bytes: @memory_bytes, call_depth: @call_depth)
    end
  end

  struct CallResult
    getter value : Value
    getter stats : Stats

    def initialize(@value : Value, @stats : Stats)
    end
  end

  struct StepDone
    getter value : Value
    getter stats : Stats

    def initialize(@value : Value, @stats : Stats)
    end
  end

  struct StepYielded
  end

  struct StepHostCall
    getter name : String
    getter args : Array(Value)

    def initialize(@name : String, @args : Array(Value))
    end
  end

  alias Step = StepDone | StepYielded | StepHostCall

  class Program
    @ptr : Void*

    protected def initialize(@ptr : Void*)
      raise Error.new(Status::Internal, "Program: allocation failed") if @ptr.null?
    end

    def self.load(image : Bytes) : Program
      api = NativeAPI.instance
      out_ptr = Pointer(Void).null
      ptr = image.empty? ? Pointer(UInt8).null : image.to_unsafe
      Morrow.check!(api.program_load.call(ptr, LibC::SizeT.new(image.size), pointerof(out_ptr)), "load program")
      new(out_ptr)
    end

    def encode : Bytes
      api = NativeAPI.instance
      buf = Pointer(Void).null
      Morrow.check!(api.program_encode.call(raw_ptr, pointerof(buf)), "encode program")
      api.take_buffer_bytes(buf)
    end

    def logical_size : UInt64
      NativeAPI.instance.program_logical_size.call(raw_ptr)
    end

    def schema_json : String
      api = NativeAPI.instance
      buf = Pointer(Void).null
      Morrow.check!(api.program_schema_json.call(raw_ptr, pointerof(buf)), "schema json")
      api.take_buffer_string(buf)
    end

    def schema : JSON::Any
      JSON.parse(schema_json)
    end

    def export_reaches_json(export_name : String) : String
      api = NativeAPI.instance
      buf = Pointer(Void).null
      Morrow.check!(api.program_reaches_json.call(raw_ptr, api.to_str(export_name), pointerof(buf)), "reaches #{export_name}")
      api.take_buffer_string(buf)
    end

    def export_reaches(export_name : String) : Array(String)
      Array(String).from_json(export_reaches_json(export_name))
    end

    def replay_json(transcript_json : String) : String
      api = NativeAPI.instance
      buf = Pointer(Void).null
      st = api.replay_json.call(raw_ptr, api.to_str(transcript_json), pointerof(buf))
      if st != Status::Ok
        detail = api.from_str(api.last_error.call)
        msg = detail.empty? ? "replay" : "replay (#{detail})"
        Morrow.check!(st, msg)
      end
      api.take_buffer_string(buf)
    end

    def replay(transcript_json : String) : JSON::Any
      JSON.parse(replay_json(transcript_json))
    end

    def close : Nil
      unless @ptr.null?
        p = @ptr
        @ptr = Pointer(Void).null
        NativeAPI.instance.program_free.call(p)
      end
    end

    def finalize
      close
    end

    protected def raw_ptr : Void*
      raise Error.new(Status::InvalidArg, "Program is closed") if @ptr.null?
      @ptr
    end
  end

  class SourceSet
    @ptr : Void*

    def initialize(modules : Hash(String, String)? = nil)
      @ptr = NativeAPI.instance.sources_new.call
      raise Error.new(Status::Internal, "SourceSet: allocation failed") if @ptr.null?
      if modules
        begin
          modules.each { |name, text| add(name, text) }
        rescue ex
          close
          raise ex
        end
      end
    end

    def add(name : String, text : String) : self
      api = NativeAPI.instance
      Morrow.check!(api.sources_add.call(raw_ptr, api.to_str(name), api.to_str(text)), "add source #{name}")
      self
    end

    def add_bytes(name : String, bytes : Bytes) : self
      api = NativeAPI.instance
      Morrow.check!(api.sources_add.call(raw_ptr, api.to_str(name), api.to_str(bytes)), "add source #{name}")
      self
    end

    def compile(root : String) : Program
      api = NativeAPI.instance
      prog = Pointer(Void).null
      diags = Pointer(Void).null
      st = api.compile.call(raw_ptr, api.to_str(root), pointerof(prog), pointerof(diags))
      if st == Status::Ok
        api.diagnostics_free.call(diags) unless diags.null?
        return Program.new(prog)
      end
      unless diags.null?
        json = begin
          api.from_str(api.diagnostics_json.call(diags))
        ensure
          api.diagnostics_free.call(diags)
        end
        raise CompileError.new(json)
      end
      Morrow.check!(st, "compile")
      raise Error.new(Status::Internal, "compile: unreachable")
    end

    def close : Nil
      unless @ptr.null?
        p = @ptr
        @ptr = Pointer(Void).null
        NativeAPI.instance.sources_free.call(p)
      end
    end

    def finalize
      close
    end

    private def raw_ptr : Void*
      raise Error.new(Status::InvalidArg, "SourceSet is closed") if @ptr.null?
      @ptr
    end
  end

  class Instance
    @ptr : Void*
    @hosts : Hash(String, HostFn)

    protected def initialize(@ptr : Void*, @hosts : Hash(String, HostFn))
      raise Error.new(Status::Internal, "Instance: allocation failed") if @ptr.null?
    end

    def host(name : String) : HostFn?
      @hosts[name]?
    end

    def call(
      export_name : String,
      args : Array(Value) = [] of Value,
      limits : Limits? = nil,
      slice_fuel : UInt64 = UNLIMITED_SLICE
    ) : CallResult
      vm = Vm.new
      begin
        vm.call(self, export_name, args, limits: limits, slice_fuel: slice_fuel)
      ensure
        vm.close
      end
    end

    def close : Nil
      unless @ptr.null?
        p = @ptr
        @ptr = Pointer(Void).null
        NativeAPI.instance.instance_free.call(p)
      end
    end

    def finalize
      close
    end

    protected def raw_ptr : Void*
      raise Error.new(Status::InvalidArg, "Instance is closed") if @ptr.null?
      @ptr
    end
  end

  class Linker
    @ptr : Void*
    @hosts : Hash(String, HostFn)

    def initialize
      @ptr = NativeAPI.instance.linker_new.call
      raise Error.new(Status::Internal, "Linker: allocation failed") if @ptr.null?
      @hosts = {} of String => HostFn
    end

    def defer(qualified_name : String) : self
      api = NativeAPI.instance
      Morrow.check!(api.linker_defer.call(raw_ptr, api.to_str(qualified_name)), "defer #{qualified_name}")
      self
    end

    def bind(qualified_name : String, &block : Array(Value) -> Value) : self
      self.defer(qualified_name)
      @hosts[qualified_name] = block
      self
    end

    def instantiate(program : Program) : Instance
      api = NativeAPI.instance
      out_ptr = Pointer(Void).null
      Morrow.check!(api.linker_instantiate.call(raw_ptr, program.raw_ptr, pointerof(out_ptr)), "instantiate")
      Instance.new(out_ptr, @hosts.dup)
    end

    def close : Nil
      unless @ptr.null?
        p = @ptr
        @ptr = Pointer(Void).null
        NativeAPI.instance.linker_free.call(p)
      end
    end

    def finalize
      close
    end

    private def raw_ptr : Void*
      raise Error.new(Status::InvalidArg, "Linker is closed") if @ptr.null?
      @ptr
    end
  end

  class Vm
    @ptr : Void*

    def initialize
      @ptr = NativeAPI.instance.vm_new.call
      raise Error.new(Status::Internal, "Vm: allocation failed") if @ptr.null?
    end

    def start(
      instance : Instance,
      export_name : String,
      args : Array(Value) = [] of Value,
      limits : Limits? = nil
    ) : Nil
      api = NativeAPI.instance
      arg_ptrs = Value.convert_all(args)
      trap = Pointer(Void).null
      c_limits = limits ? limits.to_c : LibMorrow::MorrowLimits.new
      lim_ptr = limits ? pointerof(c_limits) : Pointer(LibMorrow::MorrowLimits).null
      st = begin
        arr = arg_ptrs.empty? ? Pointer(Void*).null : arg_ptrs.to_unsafe
        api.vm_start.call(
          raw_ptr,
          instance.raw_ptr,
          api.to_str(export_name),
          arr,
          LibC::SizeT.new(arg_ptrs.size),
          lim_ptr,
          pointerof(trap)
        )
      ensure
        arg_ptrs.each { |p| api.value_free.call(p) }
      end
      raise take_trap(trap) if st == Status::Trap && !trap.null?
      Morrow.check!(st, "start #{export_name}")
    end

    def resume(slice_fuel : UInt64 = UNLIMITED_SLICE) : Step
      api = NativeAPI.instance
      kind = LibMorrow::StepKind::Done
      result = Pointer(Void).null
      trap = Pointer(Void).null
      stats = LibMorrow::MorrowStats.new
      st = api.vm_resume.call(
        raw_ptr,
        slice_fuel,
        pointerof(kind),
        pointerof(result),
        pointerof(trap),
        pointerof(stats)
      )
      raise take_trap(trap) if st == Status::Trap && !trap.null?
      Morrow.check!(st, "resume")
      case kind
      when LibMorrow::StepKind::Done
        StepDone.new(Value.take(result), Stats.new(stats.fuel_used, stats.mem_peak))
      when LibMorrow::StepKind::Yielded
        StepYielded.new
      when LibMorrow::StepKind::HostCall
        pending_call
      else
        raise Error.new(Status::Internal, "unknown step kind #{kind}")
      end
    end

    def pending_call : StepHostCall
      api = NativeAPI.instance
      name = LibMorrow::MorrowStr.new
      args_ptr = Pointer(Void*).null
      argc = LibC::SizeT.new(0)
      Morrow.check!(api.vm_pending_call.call(raw_ptr, pointerof(name), pointerof(args_ptr), pointerof(argc)), "pending call")
      count = argc.to_i
      values = Array(Value).new(count) { |i| Value.from_c(args_ptr[i]) }
      StepHostCall.new(api.from_str(name), values)
    end

    def provide(value : Value, host_fuel : UInt64 = 0_u64) : Bool
      api = NativeAPI.instance
      ptr = value.to_c
      # morrow_vm_provide consumes ptr even on failure.
      st = api.vm_provide.call(raw_ptr, ptr, host_fuel)
      return false if st == Status::Trap
      Morrow.check!(st, "provide")
      true
    end

    def provide_error(message : String) : Bool
      api = NativeAPI.instance
      st = api.vm_provide_error.call(raw_ptr, api.to_str(message))
      return false if st == Status::Trap
      Morrow.check!(st, "provide error")
      true
    end

    def cancel : Nil
      NativeAPI.instance.vm_cancel.call(@ptr) unless @ptr.null?
    end

    def set_recording(enabled : Bool) : Nil
      Morrow.check!(NativeAPI.instance.vm_set_recording.call(raw_ptr, enabled ? 1_u8 : 0_u8), "set recording")
    end

    def take_transcript_json : String?
      api = NativeAPI.instance
      buf = Pointer(Void).null
      st = api.vm_take_transcript_json.call(raw_ptr, pointerof(buf))
      return nil if st == Status::NotFound
      Morrow.check!(st, "take transcript json")
      api.take_buffer_string(buf)
    end

    def call(
      instance : Instance,
      export_name : String,
      args : Array(Value) = [] of Value,
      limits : Limits? = nil,
      slice_fuel : UInt64 = UNLIMITED_SLICE
    ) : CallResult
      start(instance, export_name, args, limits: limits)
      begin
        loop do
          step = resume(slice_fuel)
          case step
          when StepDone
            return CallResult.new(step.value, step.stats)
          when StepYielded
            next
          when StepHostCall
            fn = instance.host(step.name)
            if fn.nil?
              provide_error("no host function bound for #{step.name}")
              next
            end
            reply = begin
              fn.call(step.args)
            rescue ex : HostCallError
              provide_error(ex.message || "host error")
              next
            end
            provide(reply)
          end
        end
      rescue ex
        cancel
        raise ex
      end
    end

    def close : Nil
      unless @ptr.null?
        p = @ptr
        @ptr = Pointer(Void).null
        NativeAPI.instance.vm_free.call(p)
      end
    end

    def finalize
      close
    end

    private def raw_ptr : Void*
      raise Error.new(Status::InvalidArg, "Vm is closed") if @ptr.null?
      @ptr
    end

    private def take_trap(trap : Void*) : TrapError
      api = NativeAPI.instance
      begin
        kind = api.trap_kind_get.call(trap)
        msg = api.from_str(api.trap_message.call(trap))
        json = api.from_str(api.trap_json.call(trap))
        raw_stats = api.trap_stats.call(trap)
        TrapError.new(kind, msg, json, Stats.new(raw_stats.fuel_used, raw_stats.mem_peak))
      ensure
        api.trap_free.call(trap) unless trap.null?
      end
    end
  end
end
