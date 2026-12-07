// C shims between the Morrow ABI and the exported Go callbacks.
//
// cgo cannot export Go functions whose parameters carry C `const` qualifiers, so
// these wrappers give the Go exports the exact `morrow_host_fn` / `morrow_drop_fn`
// signatures declared in morrow.h.

#include "morrow.h"
#include "_cgo_export.h"

morrow_status morrow_go_host_trampoline(void *userdata, morrow_call *call,
                                        const morrow_value *const *args, size_t argc,
                                        morrow_value **out_result) {
    return goMorrowHostCall(userdata, call, (morrow_value **)args, argc, out_result);
}

void morrow_go_drop_handle(void *userdata) {
    goMorrowDropHandle(userdata);
}
