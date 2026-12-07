/*
 * Forwards to the canonical Morrow C ABI header so the Swift package always
 * tracks c/include/morrow.h. A plain include works on every platform, where a
 * symlink would break on Windows checkouts.
 */
#include "../../../../c/include/morrow.h"
