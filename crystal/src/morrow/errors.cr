require "json"
require "./lib_morrow"

module Morrow
  alias Status = LibMorrow::Status
  alias TrapKind = LibMorrow::TrapKind
  alias ValueKind = LibMorrow::ValueKind

  struct Stats
    getter fuel_used : UInt64
    getter mem_peak : UInt64

    def initialize(@fuel_used : UInt64 = 0_u64, @mem_peak : UInt64 = 0_u64)
    end
  end

  class Error < Exception
    getter status : Status

    def initialize(@status : Status, message : String)
      super(message)
    end
  end

  class CompileError < Error
    getter diagnostics_json : String
    getter diagnostics : JSON::Any?

    def initialize(@diagnostics_json : String)
      super(Status::Compile, "compile error: #{@diagnostics_json}")
      @diagnostics = @diagnostics_json.empty? ? nil : JSON.parse(@diagnostics_json)
    end
  end

  class TrapError < Error
    getter kind : TrapKind
    getter json : String
    getter stats : Stats

    def initialize(@kind : TrapKind, message : String, @json : String, @stats : Stats)
      super(Status::Trap, message)
    end
  end

  class HostCallError < Error
    def initialize(message : String)
      super(Status::Trap, message)
    end
  end

  protected def self.check!(status : Status, context : String) : Nil
    return if status == Status::Ok
    raise Error.new(status, "#{context}: #{status.to_s.underscore}")
  end
end
