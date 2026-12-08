package morrow

import "core:c"
import "core:mem"
import "core:strings"

Unit :: struct {}

Int_Map_Entry :: struct {
	key:   i64,
	value: Value,
}

Str_Map_Entry :: struct {
	key:   string,
	value: Value,
}

Int_Map :: struct {
	entries: []Int_Map_Entry,
}

Str_Map :: struct {
	entries: []Str_Map_Entry,
}

Record :: struct {
	type_name: string,
	fields:    []Value,
}

Variant :: struct {
	type_name:    string,
	variant_name: string,
	fields:       []Value,
}

// Strongly typed Morrow value.
// Unit{} is distinct from Variant{"Option", "None", nil}, and bool is distinct from i64.
Value :: union {
	Unit,
	bool,
	i64,
	f64,
	string,
	[]Value,
	Int_Map,
	Str_Map,
	Record,
	Variant,
}

val_unit :: proc() -> Value {
	return Unit{}
}

option_some :: proc(v: Value, allocator := context.allocator) -> Value {
	fields := make([]Value, 1, allocator)
	fields[0] = v
	return Variant{
		type_name    = strings.clone("Option", allocator),
		variant_name = strings.clone("Some", allocator),
		fields       = fields,
	}
}

option_none :: proc(allocator := context.allocator) -> Value {
	return Variant{
		type_name    = strings.clone("Option", allocator),
		variant_name = strings.clone("None", allocator),
		fields       = nil,
	}
}

result_ok :: proc(v: Value, allocator := context.allocator) -> Value {
	fields := make([]Value, 1, allocator)
	fields[0] = v
	return Variant{
		type_name    = strings.clone("Result", allocator),
		variant_name = strings.clone("Ok", allocator),
		fields       = fields,
	}
}

result_err :: proc(e: Value, allocator := context.allocator) -> Value {
	fields := make([]Value, 1, allocator)
	fields[0] = e
	return Variant{
		type_name    = strings.clone("Result", allocator),
		variant_name = strings.clone("Err", allocator),
		fields       = fields,
	}
}

// Deeply frees all heap allocations owned by a Value returned from Morrow.
value_destroy :: proc(val: Value, allocator := context.allocator) {
	switch v in val {
	case Unit, bool, i64, f64:
		// nothing to free
	case string:
		delete(v, allocator)
	case []Value:
		for item in v {
			value_destroy(item, allocator)
		}
		delete(v, allocator)
	case Int_Map:
		for entry in v.entries {
			value_destroy(entry.value, allocator)
		}
		delete(v.entries, allocator)
	case Str_Map:
		for entry in v.entries {
			delete(entry.key, allocator)
			value_destroy(entry.value, allocator)
		}
		delete(v.entries, allocator)
	case Record:
		delete(v.type_name, allocator)
		for f in v.fields {
			value_destroy(f, allocator)
		}
		delete(v.fields, allocator)
	case Variant:
		delete(v.type_name, allocator)
		delete(v.variant_name, allocator)
		for f in v.fields {
			value_destroy(f, allocator)
		}
		delete(v.fields, allocator)
	}
}

@(private)
convert_all_to_c :: proc(values: []Value, allocator := context.temp_allocator) -> (ptrs: []Raw_Value, status: Status) {
	api := ensure_loaded()
	if len(values) == 0 {
		return nil, .Ok
	}
	ptrs = make([]Raw_Value, len(values), allocator)
	for v, i in values {
		raw, st := value_to_c(v)
		if st != .Ok {
			for j in 0 ..< i {
				api.value_free(ptrs[j])
			}
			delete(ptrs, allocator)
			return nil, st
		}
		ptrs[i] = raw
	}
	return ptrs, .Ok
}

@(private)
value_to_c :: proc(val: Value) -> (raw: Raw_Value, status: Status) {
	api := ensure_loaded()
	switch v in val {
	case Unit:
		return api.value_unit(), .Ok
	case bool:
		return api.value_bool(v), .Ok
	case i64:
		return api.value_int(v), .Ok
	case f64:
		out: Raw_Value
		st := api.value_float(v, &out)
		return out, st
	case string:
		out: Raw_Value
		st := api.value_string(to_cstr(v), &out)
		return out, st
	case []Value:
		list := api.value_list_new()
		for item in v {
			elem, st := value_to_c(item)
			if st != .Ok {
				api.value_free(list)
				return nil, st
			}
			// morrow_value_list_push consumes elem even on failure.
			st = api.value_list_push(list, elem)
			if st != .Ok {
				api.value_free(list)
				return nil, st
			}
		}
		return list, .Ok
	case Int_Map:
		m := api.value_map_new()
		for entry in v.entries {
			elem, st := value_to_c(entry.value)
			if st != .Ok {
				api.value_free(m)
				return nil, st
			}
			st = api.value_map_insert_int(m, entry.key, elem)
			if st != .Ok {
				api.value_free(m)
				return nil, st
			}
		}
		return m, .Ok
	case Str_Map:
		m := api.value_map_new()
		for entry in v.entries {
			elem, st := value_to_c(entry.value)
			if st != .Ok {
				api.value_free(m)
				return nil, st
			}
			st = api.value_map_insert_str(m, to_cstr(entry.key), elem)
			if st != .Ok {
				api.value_free(m)
				return nil, st
			}
		}
		return m, .Ok
	case Record:
		ptrs, st := convert_all_to_c(v.fields, context.temp_allocator)
		if st != .Ok {
			return nil, st
		}
		defer delete(ptrs, context.temp_allocator)
		arr: [^]Raw_Value = raw_data(ptrs) if len(ptrs) > 0 else nil
		out: Raw_Value
		// morrow_value_record_new consumes all field handles even on failure.
		st = api.value_record_new(to_cstr(v.type_name), arr, c.size_t(len(ptrs)), &out)
		return out, st
	case Variant:
		ptrs, st := convert_all_to_c(v.fields, context.temp_allocator)
		if st != .Ok {
			return nil, st
		}
		defer delete(ptrs, context.temp_allocator)
		arr: [^]Raw_Value = raw_data(ptrs) if len(ptrs) > 0 else nil
		out: Raw_Value
		// morrow_value_variant_new consumes all field handles even on failure.
		st = api.value_variant_new(to_cstr(v.type_name), to_cstr(v.variant_name), arr, c.size_t(len(ptrs)), &out)
		return out, st
	case:
		return api.value_unit(), .Ok
	}
}

@(private)
value_from_c :: proc(ptr: Raw_Value, allocator := context.allocator) -> (val: Value, status: Status) {
	api := ensure_loaded()
	kind := api.value_kind_get(ptr)
	switch kind {
	case .Unit:
		return Unit{}, .Ok
	case .Bool:
		b: bool
		st := api.value_as_bool(ptr, &b)
		return b, st
	case .Int:
		n: i64
		st := api.value_as_int(ptr, &n)
		return n, st
	case .Float:
		f: f64
		st := api.value_as_float(ptr, &f)
		return f, st
	case .String:
		s: CStr
		st := api.value_as_str(ptr, &s)
		if st != .Ok {
			return Unit{}, st
		}
		return from_cstr_clone(s, allocator), .Ok
	case .List:
		n := int(api.value_len(ptr))
		items := make([]Value, n, allocator)
		for i in 0 ..< n {
			elem := api.value_list_get(ptr, c.size_t(i))
			v, st := value_from_c(elem, allocator)
			if st != .Ok {
				for j in 0 ..< i {
					value_destroy(items[j], allocator)
				}
				delete(items, allocator)
				return Unit{}, st
			}
			items[i] = v
		}
		return items, .Ok
	case .Map:
		n := int(api.value_len(ptr))
		if n == 0 {
			return Str_Map{entries = nil}, .Ok
		}
		key_kind: Value_Kind
		int_key: i64
		str_key: CStr
		val_ptr: Raw_Value
		st := api.value_map_entry(ptr, 0, &key_kind, &int_key, &str_key, &val_ptr)
		if st != .Ok {
			return Unit{}, st
		}
		if key_kind == .String {
			entries := make([]Str_Map_Entry, n, allocator)
			v0, st0 := value_from_c(val_ptr, allocator)
			if st0 != .Ok {
				delete(entries, allocator)
				return Unit{}, st0
			}
			entries[0] = Str_Map_Entry{key = from_cstr_clone(str_key, allocator), value = v0}
			for i in 1 ..< n {
				st = api.value_map_entry(ptr, c.size_t(i), &key_kind, &int_key, &str_key, &val_ptr)
				if st != .Ok {
					for j in 0 ..< i {
						delete(entries[j].key, allocator)
						value_destroy(entries[j].value, allocator)
					}
					delete(entries, allocator)
					return Unit{}, st
				}
				vi, sti := value_from_c(val_ptr, allocator)
				if sti != .Ok {
					for j in 0 ..< i {
						delete(entries[j].key, allocator)
						value_destroy(entries[j].value, allocator)
					}
					delete(entries, allocator)
					return Unit{}, sti
				}
				entries[i] = Str_Map_Entry{key = from_cstr_clone(str_key, allocator), value = vi}
			}
			return Str_Map{entries = entries}, .Ok
		} else {
			entries := make([]Int_Map_Entry, n, allocator)
			v0, st0 := value_from_c(val_ptr, allocator)
			if st0 != .Ok {
				delete(entries, allocator)
				return Unit{}, st0
			}
			entries[0] = Int_Map_Entry{key = int_key, value = v0}
			for i in 1 ..< n {
				st = api.value_map_entry(ptr, c.size_t(i), &key_kind, &int_key, &str_key, &val_ptr)
				if st != .Ok {
					for j in 0 ..< i {
						value_destroy(entries[j].value, allocator)
					}
					delete(entries, allocator)
					return Unit{}, st
				}
				vi, sti := value_from_c(val_ptr, allocator)
				if sti != .Ok {
					for j in 0 ..< i {
						value_destroy(entries[j].value, allocator)
					}
					delete(entries, allocator)
					return Unit{}, sti
				}
				entries[i] = Int_Map_Entry{key = int_key, value = vi}
			}
			return Int_Map{entries = entries}, .Ok
		}
	case .Record, .Variant:
		n := int(api.value_len(ptr))
		fields: []Value = nil
		if n > 0 {
			fields = make([]Value, n, allocator)
			for i in 0 ..< n {
				f := api.value_field_get(ptr, c.size_t(i))
				fv, st := value_from_c(f, allocator)
				if st != .Ok {
					for j in 0 ..< i {
						value_destroy(fields[j], allocator)
					}
					delete(fields, allocator)
					return Unit{}, st
				}
				fields[i] = fv
			}
		}
		tname_c: CStr
		st := api.value_type_name(ptr, &tname_c)
		if st != .Ok {
			for f in fields {
				value_destroy(f, allocator)
			}
			delete(fields, allocator)
			return Unit{}, st
		}
		tname := from_cstr_clone(tname_c, allocator)
		if kind == .Record {
			return Record{type_name = tname, fields = fields}, .Ok
		}
		vname_c: CStr
		st = api.value_variant_name(ptr, &vname_c)
		if st != .Ok {
			delete(tname, allocator)
			for f in fields {
				value_destroy(f, allocator)
			}
			delete(fields, allocator)
			return Unit{}, st
		}
		return Variant{
			type_name    = tname,
			variant_name = from_cstr_clone(vname_c, allocator),
			fields       = fields,
		}, .Ok
	}
	return Unit{}, .Internal
}

@(private)
value_take_c :: proc(ptr: Raw_Value, allocator := context.allocator) -> (val: Value, status: Status) {
	api := ensure_loaded()
	defer if ptr != nil {
		api.value_free(ptr)
	}
	return value_from_c(ptr, allocator)
}

canonical :: proc(val: Value, allocator := context.allocator) -> (text: string, status: Status) {
	api := ensure_loaded()
	raw, st := value_to_c(val)
	if st != .Ok {
		return "", st
	}
	defer api.value_free(raw)
	buf: Raw_Buffer
	st = api.value_format_canonical(raw, &buf)
	if st != .Ok {
		return "", st
	}
	return take_buffer_string(buf, allocator), .Ok
}

// Silence unused import warning when mem is used only by sibling files.
@(private)
_ :: mem.Allocator
