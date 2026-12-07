package morrow

// Exported Go callbacks reached through the C shims in shim.c. A file that
// uses //export may only declare, not define, C functions in its preamble.

/*
#include <stdlib.h>
#include "morrow.h"
*/
import "C"

import (
	"fmt"
	"runtime/cgo"
	"unsafe"
)

//export goMorrowHostCall
func goMorrowHostCall(userdata unsafe.Pointer, call *C.morrow_call, args **C.morrow_value, argc C.size_t, out **C.morrow_value) (status C.morrow_status) {
	ctx := &Call{p: call}
	// A Go panic must not unwind through C frames: turn it into a HostError.
	defer func() {
		if r := recover(); r != nil {
			ctx.SetError(fmt.Sprintf("host function panicked: %v", r))
			status = C.MORROW_ERR_INTERNAL
		}
	}()

	fn := (*(*cgo.Handle)(userdata)).Value().(HostFunc)
	refs := make([]ValueRef, int(argc))
	if argc > 0 {
		for i, p := range unsafe.Slice(args, int(argc)) {
			refs[i] = ValueRef{p: p}
		}
	}
	value, err := fn(ctx, refs)
	if err != nil {
		if value != nil {
			value.Close()
		}
		if !ctx.messageSet {
			ctx.SetError(err.Error())
		}
		// Any non-zero status makes the VM trap with HostError.
		return C.MORROW_ERR_INVALID_ARG
	}
	if value == nil || value.p == nil {
		ctx.SetError("host function returned a nil value")
		return C.MORROW_ERR_INVALID_ARG
	}
	*out = value.release()
	return C.MORROW_OK
}

//export goMorrowDropHandle
func goMorrowDropHandle(userdata unsafe.Pointer) {
	slot := (*cgo.Handle)(userdata)
	slot.Delete()
	C.free(userdata)
}
