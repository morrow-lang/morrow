# frozen_string_literal: true

module Morrow
  I64_MIN = -(1 << 63)
  I64_MAX = (1 << 63) - 1

  module ValueKind
    UNIT = 0
    BOOL = 1
    INT = 2
    FLOAT = 3
    STRING = 4
    LIST = 5
    MAP = 6
    RECORD = 7
    VARIANT = 8
  end

  Record = Struct.new(:type_name, :fields) do
    def initialize(type_name, fields = [])
      super(type_name.to_s, Array(fields))
    end
  end

  Variant = Struct.new(:type_name, :variant_name, :fields) do
    def initialize(type_name, variant_name, fields = [])
      super(type_name.to_s, variant_name.to_s, Array(fields))
    end
  end

  module Option
    def self.some(value)
      Variant.new("Option", "Some", [value])
    end

    def self.none
      Variant.new("Option", "None", [])
    end
  end

  module Result
    def self.ok(value)
      Variant.new("Result", "Ok", [value])
    end

    def self.err(error)
      Variant.new("Result", "Err", [error])
    end
  end

  module Values
    module_function

    def check_int!(value)
      if value < I64_MIN || value > I64_MAX
        raise RangeError, "#{value} does not fit in a signed 64-bit Morrow Int"
      end

      value
    end

    def owned_out(status, slot, context)
      Morrow.check_status!(status, context)
      ptr = ABI.read_ptr(slot)
      raise MorrowError.new(Status::INTERNAL, "#{context}: null value") if ptr == 0

      ptr
    end

    def convert_all(values)
      ptrs = []
      values.each { |v| ptrs << to_c(v) }
      ptrs
    rescue Exception
      ptrs.each { |p| ABI::MORROW_VALUE_FREE.call(Fiddle::Pointer.new(p)) }
      raise
    end

    def to_c(value)
      case value
      when nil
        ABI::MORROW_VALUE_UNIT.call.to_i
      when true, false
        ABI::MORROW_VALUE_BOOL.call(value ? 1 : 0).to_i
      when Integer
        ABI::MORROW_VALUE_INT.call(check_int!(value)).to_i
      when Float
        raise ArgumentError, "Morrow Float must be finite, got #{value.inspect}" unless value.finite?

        slot = ABI.alloc_ptr_slot
        st = ABI::MORROW_VALUE_FLOAT.call(value, slot)
        owned_out(st, slot, "float")
      when String
        utf8 = encode_utf8(value)
        slot = ABI.alloc_ptr_slot
        st = ABI::MORROW_VALUE_STRING.call(utf8, slot)
        owned_out(st, slot, "string")
      when Array
        list_ptr = ABI::MORROW_VALUE_LIST_NEW.call.to_i
        begin
          value.each do |item|
            elem_ptr = to_c(item)
            st = ABI::MORROW_VALUE_LIST_PUSH.call(Fiddle::Pointer.new(list_ptr), Fiddle::Pointer.new(elem_ptr))
            Morrow.check_status!(st, "list push")
          end
        rescue Exception
          ABI::MORROW_VALUE_FREE.call(Fiddle::Pointer.new(list_ptr))
          raise
        end
        list_ptr
      when Hash
        map_to_c(value)
      when Record
        ptrs = convert_all(value.fields)
        arr = ABI.pack_ptr_array(ptrs)
        slot = ABI.alloc_ptr_slot
        # morrow_value_record_new consumes all field handles even on failure.
        st = ABI::MORROW_VALUE_RECORD_NEW.call(encode_utf8(value.type_name), arr, ptrs.length, slot)
        owned_out(st, slot, "record #{value.type_name}")
      when Variant
        ptrs = convert_all(value.fields)
        arr = ABI.pack_ptr_array(ptrs)
        slot = ABI.alloc_ptr_slot
        # morrow_value_variant_new consumes all field handles even on failure.
        st = ABI::MORROW_VALUE_VARIANT_NEW.call(
          encode_utf8(value.type_name),
          encode_utf8(value.variant_name),
          arr,
          ptrs.length,
          slot
        )
        owned_out(st, slot, "variant #{value.type_name}::#{value.variant_name}")
      else
        raise TypeError, "cannot convert #{value.class} to a Morrow value"
      end
    end

    def map_to_c(hash)
      keys = hash.keys
      if keys.any? { |k| !(k.is_a?(Integer) || k.is_a?(String)) }
        raise TypeError, "Morrow map keys must be Integer or String"
      end

      if keys.any? { |k| k.is_a?(Integer) } && keys.any? { |k| k.is_a?(String) }
        raise TypeError, "Morrow map keys must all be Integer or all be String"
      end

      map_ptr = ABI::MORROW_VALUE_MAP_NEW.call.to_i
      begin
        hash.each do |k, v|
          val_ptr = to_c(v)
          if k.is_a?(String)
            st = ABI::MORROW_VALUE_MAP_INSERT_STR.call(map_ptr, encode_utf8(k), val_ptr)
          else
            st = ABI::MORROW_VALUE_MAP_INSERT_INT.call(
              Fiddle::Pointer.new(map_ptr),
              check_int!(k),
              Fiddle::Pointer.new(val_ptr)
            )
          end
          Morrow.check_status!(st, "map insert")
        end
      rescue Exception
        ABI::MORROW_VALUE_FREE.call(Fiddle::Pointer.new(map_ptr))
        raise
      end
      map_ptr
    end

    def encode_utf8(str)
      return str if str.encoding == Encoding::UTF_8 && str.valid_encoding?
      return str if str.encoding == Encoding::ASCII_8BIT

      str.encode(Encoding::UTF_8)
    end

    def read_text(fn, handle, context)
      slot = Fiddle::Pointer.malloc(ABI::LibFFI::SLICE_SIZE, Fiddle::RUBY_FREE)
      st = fn.call(handle, slot)
      Morrow.check_status!(st, context)
      ABI.read_str_slot(slot)
    end

    def from_c(ptr_int)
      handle = ptr_int.is_a?(Fiddle::Pointer) ? ptr_int : Fiddle::Pointer.new(ptr_int)
      kind = ABI::MORROW_VALUE_KIND_GET.call(handle)
      case kind
      when ValueKind::UNIT
        nil
      when ValueKind::BOOL
        out = Fiddle::Pointer.malloc(1, Fiddle::RUBY_FREE)
        Morrow.check_status!(ABI::MORROW_VALUE_AS_BOOL.call(handle, out), "as bool")
        out[0, 1].unpack1("C") != 0
      when ValueKind::INT
        out = Fiddle::Pointer.malloc(8, Fiddle::RUBY_FREE)
        Morrow.check_status!(ABI::MORROW_VALUE_AS_INT.call(handle, out), "as int")
        out[0, 8].unpack1("q")
      when ValueKind::FLOAT
        out = Fiddle::Pointer.malloc(8, Fiddle::RUBY_FREE)
        Morrow.check_status!(ABI::MORROW_VALUE_AS_FLOAT.call(handle, out), "as float")
        out[0, 8].unpack1("d")
      when ValueKind::STRING
        read_text(ABI::MORROW_VALUE_AS_STR, handle, "as str")
      when ValueKind::LIST
        len = ABI::MORROW_VALUE_LEN.call(handle)
        Array.new(len) { |i| from_c(ABI::MORROW_VALUE_LIST_GET.call(handle, i)) }
      when ValueKind::MAP
        len = ABI::MORROW_VALUE_LEN.call(handle)
        result = {}
        key_kind_buf = Fiddle::Pointer.malloc(4, Fiddle::RUBY_FREE)
        int_key_buf = Fiddle::Pointer.malloc(8, Fiddle::RUBY_FREE)
        str_key_buf = Fiddle::Pointer.malloc(ABI::LibFFI::SLICE_SIZE, Fiddle::RUBY_FREE)
        val_buf = ABI.alloc_ptr_slot
        len.times do |i|
          st = ABI::MORROW_VALUE_MAP_ENTRY.call(handle, i, key_kind_buf, int_key_buf, str_key_buf, val_buf)
          Morrow.check_status!(st, "map entry")
          key_kind = key_kind_buf[0, 4].unpack1("l")
          key = if key_kind == ValueKind::STRING
                  ABI.read_str_slot(str_key_buf)
                else
                  int_key_buf[0, 8].unpack1("q")
                end
          result[key] = from_c(ABI.read_ptr(val_buf))
        end
        result
      when ValueKind::RECORD, ValueKind::VARIANT
        len = ABI::MORROW_VALUE_LEN.call(handle)
        fields = Array.new(len) { |i| from_c(ABI::MORROW_VALUE_FIELD_GET.call(handle, i)) }
        type_name = read_text(ABI::MORROW_VALUE_TYPE_NAME, handle, "type name")
        if kind == ValueKind::RECORD
          Record.new(type_name, fields)
        else
          variant_name = read_text(ABI::MORROW_VALUE_VARIANT_NAME, handle, "variant name")
          Variant.new(type_name, variant_name, fields)
        end
      else
        raise MorrowError.new(Status::INTERNAL, "unknown value kind #{kind}")
      end
    end

    def take(ptr_int)
      from_c(ptr_int)
    ensure
      ABI::MORROW_VALUE_FREE.call(Fiddle::Pointer.new(ptr_int)) if ptr_int && ptr_int != 0
    end

    def canonical(value)
      ptr = to_c(value)
      begin
        slot = ABI.alloc_ptr_slot
        st = ABI::MORROW_VALUE_FORMAT_CANONICAL.call(Fiddle::Pointer.new(ptr), slot)
        Morrow.check_status!(st, "format canonical")
        ABI.take_buffer(ABI.read_ptr(slot)).force_encoding(Encoding::UTF_8)
      ensure
        ABI::MORROW_VALUE_FREE.call(Fiddle::Pointer.new(ptr))
      end
    end
  end

  def self.canonical(value)
    Values.canonical(value)
  end
end
