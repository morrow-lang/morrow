require "./lib_morrow"
require "./errors"

module Morrow
  struct Record
    getter type_name : String
    getter fields : Array(Value)

    def initialize(@type_name : String, @fields : Array(Value) = [] of Value)
    end

    def ==(other : self) : Bool
      @type_name == other.type_name && @fields == other.fields
    end
  end

  struct Variant
    getter type_name : String
    getter variant_name : String
    getter fields : Array(Value)

    def initialize(@type_name : String, @variant_name : String, @fields : Array(Value) = [] of Value)
    end

    def ==(other : self) : Bool
      @type_name == other.type_name && @variant_name == other.variant_name && @fields == other.fields
    end
  end

  # Strongly typed Morrow host value.
  # Unit (raw == nil) is completely distinct from Option::None (Variant("Option", "None")),
  # and Bool is completely distinct from Int64.
  struct Value
    alias Raw = Nil |
                Bool |
                Int64 |
                Float64 |
                String |
                Array(Value) |
                Hash(Int64, Value) |
                Hash(String, Value) |
                Record |
                Variant

    getter raw : Raw

    def initialize(@raw : Raw)
    end

    def self.unit : Value
      new(nil)
    end

    def self.bool(v : Bool) : Value
      new(v)
    end

    def self.int(v : Int64) : Value
      new(v)
    end

    def self.int(v : Int32) : Value
      new(v.to_i64)
    end

    def self.float(v : Float64) : Value
      new(v)
    end

    def self.string(v : String) : Value
      new(v)
    end

    def self.list(items : Array(Value) = [] of Value) : Value
      new(items)
    end

    def self.int_map(entries : Hash(Int64, Value) = {} of Int64 => Value) : Value
      new(entries)
    end

    def self.str_map(entries : Hash(String, Value) = {} of String => Value) : Value
      new(entries)
    end

    def self.record(type_name : String, fields : Array(Value) = [] of Value) : Value
      new(Record.new(type_name, fields))
    end

    def self.variant(type_name : String, variant_name : String, fields : Array(Value) = [] of Value) : Value
      new(Variant.new(type_name, variant_name, fields))
    end

    def self.some(value : Value) : Value
      variant("Option", "Some", [value])
    end

    def self.none : Value
      variant("Option", "None")
    end

    def self.ok(value : Value) : Value
      variant("Result", "Ok", [value])
    end

    def self.err(error : Value) : Value
      variant("Result", "Err", [error])
    end

    def unit? : Bool
      @raw.nil?
    end

    def as_bool : Bool
      @raw.as(Bool)
    end

    def as_i64 : Int64
      @raw.as(Int64)
    end

    def as_f64 : Float64
      @raw.as(Float64)
    end

    def as_s : String
      @raw.as(String)
    end

    def as_a : Array(Value)
      @raw.as(Array(Value))
    end

    def as_int_h : Hash(Int64, Value)
      @raw.as(Hash(Int64, Value))
    end

    def as_str_h : Hash(String, Value)
      @raw.as(Hash(String, Value))
    end

    def as_record : Record
      @raw.as(Record)
    end

    def as_variant : Variant
      @raw.as(Variant)
    end

    def ==(other : self) : Bool
      @raw == other.raw
    end

    def canonical : String
      Morrow.canonical(self)
    end

    protected def to_c : Void*
      api = NativeAPI.instance
      case v = @raw
      when Nil
        api.value_unit.call
      when Bool
        api.value_bool.call(v ? 1_u8 : 0_u8)
      when Int64
        api.value_int.call(v)
      when Float64
        out_ptr = Pointer(Void).null
        Morrow.check!(api.value_float.call(v, pointerof(out_ptr)), "float")
        out_ptr
      when String
        out_ptr = Pointer(Void).null
        Morrow.check!(api.value_string.call(api.to_str(v), pointerof(out_ptr)), "string")
        out_ptr
      when Array(Value)
        list_ptr = api.value_list_new.call
        begin
          v.each do |item|
            elem = item.to_c
            # morrow_value_list_push consumes elem even on failure.
            Morrow.check!(api.value_list_push.call(list_ptr, elem), "list push")
          end
        rescue ex
          api.value_free.call(list_ptr)
          raise ex
        end
        list_ptr
      when Hash(Int64, Value)
        map_ptr = api.value_map_new.call
        begin
          v.each do |k, val|
            val_ptr = val.to_c
            Morrow.check!(api.value_map_insert_int.call(map_ptr, k, val_ptr), "map insert")
          end
        rescue ex
          api.value_free.call(map_ptr)
          raise ex
        end
        map_ptr
      when Hash(String, Value)
        map_ptr = api.value_map_new.call
        begin
          v.each do |k, val|
            val_ptr = val.to_c
            Morrow.check!(api.value_map_insert_str.call(map_ptr, api.to_str(k), val_ptr), "map insert")
          end
        rescue ex
          api.value_free.call(map_ptr)
          raise ex
        end
        map_ptr
      when Record
        ptrs = Value.convert_all(v.fields)
        out_ptr = Pointer(Void).null
        arr = ptrs.empty? ? Pointer(Void*).null : ptrs.to_unsafe
        # morrow_value_record_new consumes all field handles even on failure.
        Morrow.check!(
          api.value_record_new.call(api.to_str(v.type_name), arr, LibC::SizeT.new(ptrs.size), pointerof(out_ptr)),
          "record #{v.type_name}"
        )
        out_ptr
      when Variant
        ptrs = Value.convert_all(v.fields)
        out_ptr = Pointer(Void).null
        arr = ptrs.empty? ? Pointer(Void*).null : ptrs.to_unsafe
        # morrow_value_variant_new consumes all field handles even on failure.
        Morrow.check!(
          api.value_variant_new.call(
            api.to_str(v.type_name),
            api.to_str(v.variant_name),
            arr,
            LibC::SizeT.new(ptrs.size),
            pointerof(out_ptr)
          ),
          "variant #{v.type_name}::#{v.variant_name}"
        )
        out_ptr
      else
        raise Error.new(Status::Internal, "unreachable value type")
      end
    end

    protected def self.convert_all(values : Array(Value)) : Array(Void*)
      api = NativeAPI.instance
      ptrs = Array(Void*).new(values.size)
      begin
        values.each { |v| ptrs << v.to_c }
      rescue ex
        ptrs.each { |p| api.value_free.call(p) }
        raise ex
      end
      ptrs
    end

    protected def self.from_c(ptr : Void*) : Value
      api = NativeAPI.instance
      kind = api.value_kind_get.call(ptr)
      case kind
      when ValueKind::Unit
        Value.unit
      when ValueKind::Bool
        out_bool = 0_u8
        Morrow.check!(api.value_as_bool.call(ptr, pointerof(out_bool)), "as bool")
        Value.bool(out_bool != 0_u8)
      when ValueKind::Int
        out_int = 0_i64
        Morrow.check!(api.value_as_int.call(ptr, pointerof(out_int)), "as int")
        Value.int(out_int)
      when ValueKind::Float
        out_float = 0.0_f64
        Morrow.check!(api.value_as_float.call(ptr, pointerof(out_float)), "as float")
        Value.float(out_float)
      when ValueKind::String
        out_str = LibMorrow::MorrowStr.new
        Morrow.check!(api.value_as_str.call(ptr, pointerof(out_str)), "as str")
        Value.string(api.from_str(out_str))
      when ValueKind::List
        len = api.value_len.call(ptr).to_i
        items = Array(Value).new(len) do |i|
          from_c(api.value_list_get.call(ptr, LibC::SizeT.new(i)))
        end
        Value.list(items)
      when ValueKind::Map
        len = api.value_len.call(ptr).to_i
        return Value.str_map if len == 0

        key_kind = ValueKind::Int
        int_key = 0_i64
        str_key = LibMorrow::MorrowStr.new
        val_ptr = Pointer(Void).null

        # Peek first entry to determine map key type.
        Morrow.check!(
          api.value_map_entry.call(ptr, LibC::SizeT.new(0), pointerof(key_kind), pointerof(int_key), pointerof(str_key), pointerof(val_ptr)),
          "map entry"
        )
        if key_kind == ValueKind::String
          map = Hash(String, Value).new(initial_capacity: len)
          map[api.from_str(str_key)] = from_c(val_ptr)
          (1...len).each do |i|
            Morrow.check!(
              api.value_map_entry.call(ptr, LibC::SizeT.new(i), pointerof(key_kind), pointerof(int_key), pointerof(str_key), pointerof(val_ptr)),
              "map entry"
            )
            map[api.from_str(str_key)] = from_c(val_ptr)
          end
          Value.str_map(map)
        else
          map = Hash(Int64, Value).new(initial_capacity: len)
          map[int_key] = from_c(val_ptr)
          (1...len).each do |i|
            Morrow.check!(
              api.value_map_entry.call(ptr, LibC::SizeT.new(i), pointerof(key_kind), pointerof(int_key), pointerof(str_key), pointerof(val_ptr)),
              "map entry"
            )
            map[int_key] = from_c(val_ptr)
          end
          Value.int_map(map)
        end
      when ValueKind::Record, ValueKind::Variant
        len = api.value_len.call(ptr).to_i
        fields = Array(Value).new(len) do |i|
          from_c(api.value_field_get.call(ptr, LibC::SizeT.new(i)))
        end
        tname_str = LibMorrow::MorrowStr.new
        Morrow.check!(api.value_type_name.call(ptr, pointerof(tname_str)), "type name")
        tname = api.from_str(tname_str)
        if kind == ValueKind::Record
          Value.record(tname, fields)
        else
          vname_str = LibMorrow::MorrowStr.new
          Morrow.check!(api.value_variant_name.call(ptr, pointerof(vname_str)), "variant name")
          Value.variant(tname, api.from_str(vname_str), fields)
        end
      else
        raise Error.new(Status::Internal, "unknown value kind #{kind}")
      end
    end

    protected def self.take(ptr : Void*) : Value
      begin
        from_c(ptr)
      ensure
        NativeAPI.instance.value_free.call(ptr) unless ptr.null?
      end
    end
  end

  def self.canonical(value : Value) : String
    api = NativeAPI.instance
    ptr = value.to_c
    begin
      buf = Pointer(Void).null
      check!(api.value_format_canonical.call(ptr, pointerof(buf)), "format canonical")
      api.take_buffer_string(buf)
    ensure
      api.value_free.call(ptr)
    end
  end
end
