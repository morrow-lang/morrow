package morrow

/*
#include "morrow.h"
*/
import "C"

import "fmt"

// Kind is the shape of a value.
type Kind uint32

const (
	KindUnit    Kind = C.MORROW_VAL_UNIT
	KindBool    Kind = C.MORROW_VAL_BOOL
	KindInt     Kind = C.MORROW_VAL_INT
	KindFloat   Kind = C.MORROW_VAL_FLOAT
	KindString  Kind = C.MORROW_VAL_STRING
	KindList    Kind = C.MORROW_VAL_LIST
	KindMap     Kind = C.MORROW_VAL_MAP
	KindRecord  Kind = C.MORROW_VAL_RECORD
	KindVariant Kind = C.MORROW_VAL_VARIANT
)

// Value is an owned value tree. Close it unless it was consumed by a
// container constructor or returned from a HostFunc.
type Value struct{ p *C.morrow_value }

func (v *Value) release() *C.morrow_value {
	p := v.p
	v.p = nil
	return p
}

// Close frees the value. Closing a consumed or nil value is a no-op.
func (v *Value) Close() {
	if v != nil {
		C.morrow_value_free(v.release())
	}
}

// Ref borrows the value for inspection or as a call argument.
func (v *Value) Ref() ValueRef { return ValueRef{p: v.p} }

func Unit() *Value       { return &Value{p: C.morrow_value_unit()} }
func Bool(b bool) *Value { return &Value{p: C.morrow_value_bool(C.bool(b))} }
func Int(n int64) *Value { return &Value{p: C.morrow_value_int(C.int64_t(n))} }
func NewList() *Value    { return &Value{p: C.morrow_value_list_new()} }
func NewMap() *Value     { return &Value{p: C.morrow_value_map_new()} }

// Float creates a Float. NaN and infinities fail with ErrNonFinite.
func Float(f float64) (*Value, error) {
	var out *C.morrow_value
	if err := statusErr("float", C.morrow_value_float(C.double(f), &out)); err != nil {
		return nil, err
	}
	return &Value{p: out}, nil
}

// String creates a String. Invalid UTF-8 fails with ErrUTF8.
func String(s string) (*Value, error) {
	var out *C.morrow_value
	if err := statusErr("string", C.morrow_value_string(cstr(s), &out)); err != nil {
		return nil, err
	}
	return &Value{p: out}, nil
}

// MustString is String for text known to be valid UTF-8.
func MustString(s string) *Value {
	v, err := String(s)
	if err != nil {
		panic(err)
	}
	return v
}

func consumeAll(fields []*Value) []*C.morrow_value {
	ptrs := make([]*C.morrow_value, len(fields))
	for i, f := range fields {
		if f != nil {
			ptrs[i] = f.release()
		}
	}
	return ptrs
}

func firstOrNil(ptrs []*C.morrow_value) **C.morrow_value {
	if len(ptrs) == 0 {
		return nil
	}
	return &ptrs[0]
}

// Record creates a record of typeName (for example "zdeck.Context", or just
// "Point" for a type declared in the root module). It consumes every field,
// also on failure.
func Record(typeName string, fields ...*Value) (*Value, error) {
	ptrs := consumeAll(fields)
	var out *C.morrow_value
	status := C.morrow_value_record_new(cstr(typeName), firstOrNil(ptrs), C.size_t(len(ptrs)), &out)
	if err := statusErr("record "+typeName, status); err != nil {
		return nil, err
	}
	return &Value{p: out}, nil
}

// Variant creates an enum variant, for example Variant("Option", "Some", Int(1)).
// It consumes every field, also on failure.
func Variant(typeName, variantName string, fields ...*Value) (*Value, error) {
	ptrs := consumeAll(fields)
	var out *C.morrow_value
	status := C.morrow_value_variant_new(cstr(typeName), cstr(variantName), firstOrNil(ptrs), C.size_t(len(ptrs)), &out)
	if err := statusErr("variant "+typeName+"::"+variantName, status); err != nil {
		return nil, err
	}
	return &Value{p: out}, nil
}

// Push appends elem to a list and consumes elem, also on failure.
func (v *Value) Push(elem *Value) error {
	return statusErr("list push", C.morrow_value_list_push(v.p, elem.release()))
}

// InsertInt inserts into an Int-keyed map and consumes val, also on failure.
// A later duplicate key overwrites the earlier value.
func (v *Value) InsertInt(key int64, val *Value) error {
	return statusErr("map insert", C.morrow_value_map_insert_int(v.p, C.int64_t(key), val.release()))
}

// InsertStr inserts into a String-keyed map and consumes val, also on failure.
func (v *Value) InsertStr(key string, val *Value) error {
	return statusErr("map insert", C.morrow_value_map_insert_str(v.p, cstr(key), val.release()))
}

// ValueRef is a borrowed, read-only view of a value. Never close it.
type ValueRef struct{ p *C.morrow_value }

func (r ValueRef) Kind() Kind { return Kind(C.morrow_value_kind_get(r.p)) }

func (r ValueRef) Bool() (bool, error) {
	var out C.bool
	err := statusErr("as bool", C.morrow_value_as_bool(r.p, &out))
	return bool(out), err
}

func (r ValueRef) Int() (int64, error) {
	var out C.int64_t
	err := statusErr("as int", C.morrow_value_as_int(r.p, &out))
	return int64(out), err
}

func (r ValueRef) Float() (float64, error) {
	var out C.double
	err := statusErr("as float", C.morrow_value_as_float(r.p, &out))
	return float64(out), err
}

// Str copies a String value into a Go string.
func (r ValueRef) Str() (string, error) {
	var out C.morrow_str
	if err := statusErr("as str", C.morrow_value_as_str(r.p, &out)); err != nil {
		return "", err
	}
	return gostr(out), nil
}

// Len is the number of list elements, map entries, fields, or string bytes.
func (r ValueRef) Len() int { return int(C.morrow_value_len(r.p)) }

// Index borrows list element i.
func (r ValueRef) Index(i int) (ValueRef, bool) {
	p := C.morrow_value_list_get(r.p, C.size_t(i))
	return ValueRef{p: p}, p != nil
}

// Field borrows record or variant field i.
func (r ValueRef) Field(i int) (ValueRef, bool) {
	p := C.morrow_value_field_get(r.p, C.size_t(i))
	return ValueRef{p: p}, p != nil
}

// MapKey is an Int or String map key.
type MapKey struct {
	IsString bool
	Int      int64
	String   string
}

// MapEntry borrows map entry i (entries are sorted by key).
func (r ValueRef) MapEntry(i int) (MapKey, ValueRef, error) {
	var kind C.morrow_value_kind
	var intKey C.int64_t
	var strKey C.morrow_str
	var val *C.morrow_value
	if err := statusErr("map entry", C.morrow_value_map_entry(r.p, C.size_t(i), &kind, &intKey, &strKey, &val)); err != nil {
		return MapKey{}, ValueRef{}, err
	}
	if kind == C.MORROW_VAL_STRING {
		return MapKey{IsString: true, String: gostr(strKey)}, ValueRef{p: val}, nil
	}
	return MapKey{Int: int64(intKey)}, ValueRef{p: val}, nil
}

func (r ValueRef) TypeName() (string, error) {
	var out C.morrow_str
	if err := statusErr("type name", C.morrow_value_type_name(r.p, &out)); err != nil {
		return "", err
	}
	return gostr(out), nil
}

func (r ValueRef) VariantName() (string, error) {
	var out C.morrow_str
	if err := statusErr("variant name", C.morrow_value_variant_name(r.p, &out)); err != nil {
		return "", err
	}
	return gostr(out), nil
}

// Canonical renders the value in Morrow's canonical printable form.
func (r ValueRef) Canonical() (string, error) {
	var buf *C.morrow_buffer
	if err := statusErr("format", C.morrow_value_format_canonical(r.p, &buf)); err != nil {
		return "", err
	}
	return string(takeBuffer(buf)), nil
}

// String implements fmt.Stringer with the canonical form.
func (r ValueRef) String() string {
	s, err := r.Canonical()
	if err != nil {
		return fmt.Sprintf("<invalid value: %v>", err)
	}
	return s
}
