#include "textflag.h"

// func enter(stack, request, entry uintptr) uint32
// Calls entry(request) with the System V convention on a private stack.
TEXT ·enter(SB), NOSPLIT, $0-28
	MOVQ stack+0(FP), DX
	MOVQ request+8(FP), DI
	MOVQ entry+16(FP), AX
	MOVQ SP, R12 // callee-saved
	MOVQ DX, SP
	CALL AX
	MOVQ R12, SP
	MOVL AX, ret+24(FP)
	RET
