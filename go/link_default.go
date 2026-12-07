//go:build !morrow_external

package morrow

// By default the binding links the debug static library built by
// `cargo build -p morrow-ffi` in this repository. Build with
// `-tags morrow_external` and set CGO_LDFLAGS to link another build instead,
// for example CGO_LDFLAGS=/path/to/release/libmorrow_ffi.a.

/*
#cgo LDFLAGS: ${SRCDIR}/../target/debug/libmorrow_ffi.a
*/
import "C"
