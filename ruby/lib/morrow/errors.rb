# frozen_string_literal: true

require "json"

module Morrow
  module Status
    OK = 0
    INVALID_ARG = 1
    COMPILE = 2
    LINK = 3
    TRAP = 4
    TYPE = 5
    NOT_FOUND = 6
    REENTRANT = 7
    BAD_BYTECODE = 8
    UTF8 = 9
    NON_FINITE = 10
    BAD_STATE = 11
    CHECKPOINT = 12
    INTERNAL = 255

    NAMES = {
      OK => "ok",
      INVALID_ARG => "invalid_arg",
      COMPILE => "compile",
      LINK => "link",
      TRAP => "trap",
      TYPE => "type",
      NOT_FOUND => "not_found",
      REENTRANT => "reentrant",
      BAD_BYTECODE => "bad_bytecode",
      UTF8 => "utf8",
      NON_FINITE => "non_finite",
      BAD_STATE => "bad_state",
      CHECKPOINT => "checkpoint",
      INTERNAL => "internal"
    }.freeze

    def self.name_for(code)
      NAMES.fetch(code, "internal")
    end
  end

  module TrapKind
    NONE = 0
    OUT_OF_FUEL = 1
    OUT_OF_MEMORY = 2
    CALL_DEPTH_EXCEEDED = 3
    INTEGER_OVERFLOW = 4
    DIVISION_BY_ZERO = 5
    FLOAT_NOT_FINITE = 6
    INDEX_OUT_OF_BOUNDS = 7
    KEY_NOT_FOUND = 8
    HOST_ERROR = 9
    HOST_TYPE_MISMATCH = 10
    BAD_BYTECODE = 11
    ASSERTION_FAILED = 12
  end

  Stats = Struct.new(:fuel_used, :mem_peak, keyword_init: true)

  class MorrowError < StandardError
    attr_reader :status

    def initialize(status, message)
      super(message)
      @status = status
    end
  end

  class CompileError < MorrowError
    attr_reader :diagnostics_json, :diagnostics

    def initialize(diagnostics_json)
      super(Status::COMPILE, "compile error: #{diagnostics_json}")
      @diagnostics_json = diagnostics_json
      @diagnostics = diagnostics_json.empty? ? nil : JSON.parse(diagnostics_json)
    end
  end

  class TrapError < MorrowError
    attr_reader :kind, :json, :stats

    def initialize(kind, message, trap_json, stats)
      super(Status::TRAP, message)
      @kind = kind
      @json = trap_json
      @stats = stats
    end
  end

  class HostCallError < MorrowError
    def initialize(message)
      super(Status::TRAP, message)
    end
  end

  def self.check_status!(status, context)
    return if status == Status::OK

    raise MorrowError.new(status, "#{context}: #{Status.name_for(status)}")
  end
end
