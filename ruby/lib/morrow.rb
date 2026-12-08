# frozen_string_literal: true

require "json"
require_relative "morrow/abi"
require_relative "morrow/errors"
require_relative "morrow/values"

module Morrow
  UNLIMITED_SLICE = (1 << 64) - 1

  def self.abi_version
    ABI::MORROW_ABI_VERSION.call
  end

  class Limits
    attr_reader :fuel, :memory_bytes, :call_depth

    def initialize(fuel: 100_000, memory_bytes: 1024 * 1024, call_depth: 64)
      @fuel = fuel
      @memory_bytes = memory_bytes
      @call_depth = call_depth
    end

    def to_c_buffer
      # struct morrow_limits { uint64_t fuel; uint64_t memory_bytes; uint32_t call_depth; } (24 bytes with tail pad)
      buf = Fiddle::Pointer.malloc(24, Fiddle::RUBY_FREE)
      buf[0, 24] = [@fuel, @memory_bytes, @call_depth, 0].pack("QQLL")
      buf
    end
  end

  CallResult = Struct.new(:value, :stats)
  StepDone = Struct.new(:value, :stats)
  StepYielded = Struct.new(:_) do
    def initialize
      super(nil)
    end
  end
  StepHostCall = Struct.new(:name, :args)

  # Base class for objects owning an opaque C handle.
  class Handle
    def self.open(*args, **kwargs)
      obj = new(*args, **kwargs)
      return obj unless block_given?

      begin
        yield obj
      ensure
        obj.close
      end
    end

    def initialize(ptr, free_fn)
      ptr_i = ptr.is_a?(Fiddle::Pointer) ? ptr.to_i : ptr.to_i
      raise MorrowError.new(Status::INTERNAL, "#{self.class}: allocation failed") if ptr_i == 0

      @cell = [ptr_i]
      @free_fn = free_fn
      ObjectSpace.define_finalizer(self, Handle.finalizer_for(@cell, free_fn))
    end

    def self.finalizer_for(cell, free_fn)
      proc do
        p = cell[0]
        if p && p != 0
          cell[0] = 0
          free_fn.call(Fiddle::Pointer.new(p))
        end
      end
    end

    def close
      p = @cell[0]
      if p && p != 0
        @cell[0] = 0
        @free_fn.call(Fiddle::Pointer.new(p))
      end
      nil
    end

    def closed?
      @cell[0] == 0
    end

    private

    def raw_ptr
      p = @cell[0]
      raise MorrowError.new(Status::INVALID_ARG, "#{self.class} is closed") if p == 0

      p
    end

    def raw_fiddle_ptr
      Fiddle::Pointer.new(raw_ptr)
    end
  end

  class Program < Handle
    def initialize(ptr)
      super(ptr, ABI::MORROW_PROGRAM_FREE)
    end

    def self.load(image)
      data = image.b
      ptr = data.bytesize == 0 ? Fiddle::Pointer.new(0) : Fiddle::Pointer[data]
      slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_PROGRAM_LOAD.call(ptr, data.bytesize, slot)
      Morrow.check_status!(st, "load program")
      new(ABI.read_ptr(slot))
    end

    def encode
      slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_PROGRAM_ENCODE.call(raw_fiddle_ptr, slot)
      Morrow.check_status!(st, "encode program")
      ABI.take_buffer(ABI.read_ptr(slot))
    end

    def logical_size
      ABI::MORROW_PROGRAM_LOGICAL_SIZE.call(raw_fiddle_ptr)
    end

    def schema_json
      slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_PROGRAM_SCHEMA_JSON.call(raw_fiddle_ptr, slot)
      Morrow.check_status!(st, "schema json")
      ABI.take_buffer(ABI.read_ptr(slot)).force_encoding(Encoding::UTF_8)
    end

    def schema
      JSON.parse(schema_json)
    end

    def export_reaches_json(export_name)
      slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_PROGRAM_REACHES_JSON.call(raw_ptr, Values.encode_utf8(export_name), slot)
      Morrow.check_status!(st, "reaches #{export_name}")
      ABI.take_buffer(ABI.read_ptr(slot)).force_encoding(Encoding::UTF_8)
    end

    def export_reaches(export_name)
      JSON.parse(export_reaches_json(export_name))
    end

    def replay_json(transcript_json)
      slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_REPLAY_JSON.call(raw_ptr, Values.encode_utf8(transcript_json), slot)
      if st != Status::OK
        detail = ABI::MORROW_LAST_ERROR.call
        msg = detail.empty? ? "replay" : "replay (#{detail})"
        Morrow.check_status!(st, msg)
      end
      ABI.take_buffer(ABI.read_ptr(slot)).force_encoding(Encoding::UTF_8)
    end

    def replay(transcript_json)
      JSON.parse(replay_json(transcript_json))
    end
  end

  class SourceSet < Handle
    def initialize(modules = nil)
      super(ABI::MORROW_SOURCES_NEW.call, ABI::MORROW_SOURCES_FREE)
      modules&.each { |name, text| add(name, text) }
    end

    def add(name, text)
      st = ABI::MORROW_SOURCES_ADD.call(raw_ptr, Values.encode_utf8(name.to_s), Values.encode_utf8(text))
      Morrow.check_status!(st, "add source #{name}")
      self
    end

    def compile(root)
      prog_slot = ABI.alloc_ptr_slot
      diags_slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_COMPILE.call(raw_ptr, Values.encode_utf8(root.to_s), prog_slot, diags_slot)
      diags_ptr = ABI.read_ptr(diags_slot)
      if st == Status::OK
        ABI::MORROW_DIAGNOSTICS_FREE.call(Fiddle::Pointer.new(diags_ptr)) if diags_ptr != 0
        return Program.new(ABI.read_ptr(prog_slot))
      end
      if diags_ptr != 0
        begin
          json = ABI::MORROW_DIAGNOSTICS_JSON.call(diags_ptr)
        ensure
          ABI::MORROW_DIAGNOSTICS_FREE.call(Fiddle::Pointer.new(diags_ptr))
        end
        raise CompileError.new(json)
      end
      Morrow.check_status!(st, "compile")
    end
  end

  class Instance < Handle
    def initialize(ptr, hosts)
      super(ptr, ABI::MORROW_INSTANCE_FREE)
      @hosts = hosts
    end

    def host(name)
      @hosts[name]
    end

    def call(export_name, *args, limits: nil, slice_fuel: UNLIMITED_SLICE)
      Vm.open do |vm|
        vm.call(self, export_name, *args, limits: limits, slice_fuel: slice_fuel)
      end
    end

    # Internal helper for Vm
    def _raw_ptr
      raw_ptr
    end
  end

  class Linker < Handle
    def initialize
      super(ABI::MORROW_LINKER_NEW.call, ABI::MORROW_LINKER_FREE)
      @hosts = {}
    end

    # Bind a Ruby callable or block to qualified_name via deferred externs (no C callbacks).
    def bind(qualified_name, callable = nil, &block)
      fn = callable || block
      raise TypeError, "host function must be callable" unless fn.respond_to?(:call)

      self.defer(qualified_name)
      @hosts[qualified_name.to_s] = fn
      self
    end

    def defer(qualified_name)
      st = ABI::MORROW_LINKER_DEFER.call(raw_ptr, Values.encode_utf8(qualified_name.to_s))
      Morrow.check_status!(st, "defer #{qualified_name}")
      self
    end

    def instantiate(program)
      slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_LINKER_INSTANTIATE.call(raw_fiddle_ptr, Fiddle::Pointer.new(program.send(:raw_ptr)), slot)
      Morrow.check_status!(st, "instantiate")
      Instance.new(ABI.read_ptr(slot), @hosts.dup)
    end
  end

  class Vm < Handle
    def initialize
      super(ABI::MORROW_VM_NEW.call, ABI::MORROW_VM_FREE)
    end

    def start(instance, export_name, *args, limits: nil)
      arg_ptrs = Values.convert_all(args)
      arg_arr = ABI.pack_ptr_array(arg_ptrs)
      limits_buf = limits ? limits.to_c_buffer : Fiddle::Pointer.new(0)
      trap_slot = ABI.alloc_ptr_slot
      begin
        st = ABI::MORROW_VM_START.call(
          raw_ptr,
          instance._raw_ptr,
          Values.encode_utf8(export_name.to_s),
          arg_arr,
          arg_ptrs.length,
          limits_buf,
          trap_slot
        )
      ensure
        arg_ptrs.each { |p| ABI::MORROW_VALUE_FREE.call(Fiddle::Pointer.new(p)) }
      end
      trap_ptr = ABI.read_ptr(trap_slot)
      raise take_trap(trap_ptr) if st == Status::TRAP && trap_ptr != 0

      Morrow.check_status!(st, "start #{export_name}")
      nil
    end

    def resume(slice_fuel = UNLIMITED_SLICE)
      kind_buf = Fiddle::Pointer.malloc(4, Fiddle::RUBY_FREE)
      res_slot = ABI.alloc_ptr_slot
      trap_slot = ABI.alloc_ptr_slot
      stats_buf = Fiddle::Pointer.malloc(ABI::LibFFI::STATS_SIZE, Fiddle::RUBY_FREE)
      st = ABI::MORROW_VM_RESUME.call(raw_fiddle_ptr, slice_fuel, kind_buf, res_slot, trap_slot, stats_buf)
      trap_ptr = ABI.read_ptr(trap_slot)
      raise take_trap(trap_ptr) if st == Status::TRAP && trap_ptr != 0

      Morrow.check_status!(st, "resume")
      kind = kind_buf[0, 4].unpack1("l")
      case kind
      when 0
        fuel_used, mem_peak = stats_buf[0, ABI::LibFFI::STATS_SIZE].unpack(ABI::LibFFI::STATS_PACK)
        StepDone.new(Values.take(ABI.read_ptr(res_slot)), Stats.new(fuel_used: fuel_used, mem_peak: mem_peak))
      when 1
        StepYielded.new
      when 2
        pending_call
      else
        raise MorrowError.new(Status::INTERNAL, "unknown step kind #{kind}")
      end
    end

    def pending_call
      name_buf = Fiddle::Pointer.malloc(ABI::LibFFI::SLICE_SIZE, Fiddle::RUBY_FREE)
      args_slot = ABI.alloc_ptr_slot
      argc_buf = Fiddle::Pointer.malloc(Fiddle::SIZEOF_SIZE_T, Fiddle::RUBY_FREE)
      st = ABI::MORROW_VM_PENDING_CALL.call(raw_fiddle_ptr, name_buf, args_slot, argc_buf)
      Morrow.check_status!(st, "pending call")

      name = ABI.read_str_slot(name_buf)
      argc = argc_buf[0, Fiddle::SIZEOF_SIZE_T].unpack1(ABI::LibFFI::SIZE_PACK)
      args_ptr = ABI.read_ptr(args_slot)
      values = if argc == 0 || args_ptr == 0
                 []
               else
                 ptrs = Fiddle::Pointer.new(args_ptr)[0, argc * ABI::LibFFI::PTR_SIZE].unpack("#{ABI::LibFFI::PTR_PACK}*")
                 ptrs.map { |p| Values.from_c(p) }
               end
      StepHostCall.new(name, values)
    end

    # Returns true if execution may continue, false if the reply triggered a trap
    # (which the next resume raises).
    def provide(value, host_fuel: 0)
      ptr = Values.to_c(value)
      # morrow_vm_provide consumes ptr even on failure.
      st = ABI::MORROW_VM_PROVIDE.call(raw_fiddle_ptr, Fiddle::Pointer.new(ptr), host_fuel)
      return false if st == Status::TRAP

      Morrow.check_status!(st, "provide")
      true
    end

    def provide_error(message)
      st = ABI::MORROW_VM_PROVIDE_ERROR.call(raw_ptr, Values.encode_utf8(message.to_s))
      return false if st == Status::TRAP

      Morrow.check_status!(st, "provide error")
      true
    end

    def cancel
      return if closed?

      ABI::MORROW_VM_CANCEL.call(raw_fiddle_ptr)
      nil
    end

    def set_recording(enabled)
      st = ABI::MORROW_VM_SET_RECORDING.call(raw_fiddle_ptr, enabled ? 1 : 0)
      Morrow.check_status!(st, "set recording")
      nil
    end

    def take_transcript_json
      slot = ABI.alloc_ptr_slot
      st = ABI::MORROW_VM_TAKE_TRANSCRIPT_JSON.call(raw_fiddle_ptr, slot)
      return nil if st == Status::NOT_FOUND

      Morrow.check_status!(st, "take transcript json")
      ABI.take_buffer(ABI.read_ptr(slot)).force_encoding(Encoding::UTF_8)
    end

    def call(instance, export_name, *args, limits: nil, slice_fuel: UNLIMITED_SLICE)
      start(instance, export_name, *args, limits: limits)
      begin
        loop do
          step = resume(slice_fuel)
          return CallResult.new(step.value, step.stats) if step.is_a?(StepDone)
          next if step.is_a?(StepYielded)

          fn = instance.host(step.name)
          if fn.nil?
            provide_error("no host function bound for #{step.name}")
            next
          end

          begin
            reply = fn.call(*step.args)
          rescue HostCallError => e
            provide_error(e.message)
            next
          end
          provide(reply)
        end
      rescue Exception
        cancel
        raise
      end
    end

    private

    def take_trap(trap_ptr)
      handle = Fiddle::Pointer.new(trap_ptr)
      kind = ABI::MORROW_TRAP_KIND_GET.call(handle)
      message = ABI::MORROW_TRAP_MESSAGE.call(trap_ptr)
      json = ABI::MORROW_TRAP_JSON.call(trap_ptr)
      fuel_used, mem_peak = ABI::MORROW_TRAP_STATS.call(trap_ptr)
      TrapError.new(kind, message, json, Stats.new(fuel_used: fuel_used, mem_peak: mem_peak))
    ensure
      ABI::MORROW_TRAP_FREE.call(Fiddle::Pointer.new(trap_ptr)) if trap_ptr && trap_ptr != 0
    end
  end
end
