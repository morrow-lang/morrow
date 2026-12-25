//go:build (linux || darwin) && (amd64 || arm64)

package morrow

import (
	"encoding/binary"
	"fmt"
	"math"
)

// Value is nil (Unit), bool, int64, float64, string, []Value, Map, Record or Variant.
// Arguments and host replies may also use int.
type Value = any

// Entry is one key and value of a Map.
type Entry struct{ Key, Value Value }

// Map keeps the script's insertion order. Keys are int64 or string.
type Map []Entry

// Record holds field values in declaration order.
type Record struct {
	Type   string
	Fields []Value
}

// Variant is a value of an enum, including Option and Result.
type Variant struct {
	Type, Name string
	Fields     []Value
}

func putStr(b []byte, s string) []byte {
	return append(binary.LittleEndian.AppendUint32(b, uint32(len(s))), s...)
}
func putValues(b []byte, vs []Value) ([]byte, error) {
	b = binary.LittleEndian.AppendUint32(b, uint32(len(vs)))
	var err error
	for _, v := range vs {
		if b, err = putValue(b, v); err != nil {
			return nil, err
		}
	}
	return b, nil
}
func putValue(b []byte, v Value) ([]byte, error) {
	switch v := v.(type) {
	case nil:
		return append(b, 0), nil
	case bool:
		if v {
			return append(b, 1, 1), nil
		}
		return append(b, 1, 0), nil
	case int:
		return putValue(b, int64(v))
	case int64:
		return binary.LittleEndian.AppendUint64(append(b, 2), uint64(v)), nil
	case float64:
		return binary.LittleEndian.AppendUint64(append(b, 3), math.Float64bits(v)), nil
	case string:
		return putStr(append(b, 4), v), nil
	case []Value:
		return putValues(append(b, 5), v)
	case Map:
		b = binary.LittleEndian.AppendUint32(append(b, 6), uint32(len(v)))
		var err error
		for _, e := range v {
			if b, err = putValue(b, e.Key); err == nil {
				b, err = putValue(b, e.Value)
			}
			if err != nil {
				return nil, err
			}
		}
		return b, nil
	case Record:
		return putValues(putStr(append(b, 7), v.Type), v.Fields)
	case Variant:
		return putValues(putStr(putStr(append(b, 8), v.Type), v.Name), v.Fields)
	}
	return nil, fmt.Errorf("morrow: cannot pass %T", v)
}

// reader decodes bytes the image produced, so malformed input is a bug and panics.
type reader struct{ b []byte }

func (r *reader) take(n int) []byte { a := r.b[:n]; r.b = r.b[n:]; return a }
func (r *reader) u32() int          { return int(binary.LittleEndian.Uint32(r.take(4))) }
func (r *reader) u64() uint64       { return binary.LittleEndian.Uint64(r.take(8)) }
func (r *reader) str() string       { return string(r.take(r.u32())) }
func (r *reader) values() []Value {
	vs := make([]Value, r.u32())
	for i := range vs {
		vs[i] = r.value()
	}
	return vs
}
func (r *reader) value() Value {
	switch tag := r.take(1)[0]; tag {
	case 0:
		return nil
	case 1:
		return r.take(1)[0] != 0
	case 2:
		return int64(r.u64())
	case 3:
		return math.Float64frombits(r.u64())
	case 4:
		return r.str()
	case 5:
		return r.values()
	case 6:
		m := make(Map, r.u32())
		for i := range m {
			m[i].Key = r.value()
			m[i].Value = r.value()
		}
		return m
	case 7:
		return Record{r.str(), r.values()}
	case 8:
		return Variant{r.str(), r.str(), r.values()}
	default:
		panic(fmt.Sprintf("morrow: bad value tag %d", tag))
	}
}
