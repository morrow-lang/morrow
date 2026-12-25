//go:build linux || darwin

#include "textflag.h"

// func enter(stack, request, entry uintptr) uint32
// Calls entry(request) with the System V convention on a private stack. The image returns
// here even after a panic, with only R12 intact, so SP and BP are reloaded from the request.
TEXT ·enter(SB), NOSPLIT, $0-28
	MOVQ stack+0(FP), DX
	MOVQ request+8(FP), R12
	MOVQ entry+16(FP), AX
	MOVQ SP, 72(R12)
	MOVQ BP, 80(R12)
	MOVQ R12, DI
	MOVQ DX, SP
	CALL AX
	MOVQ 72(R12), SP
	MOVQ 80(R12), BP
	MOVL AX, ret+24(FP)
	RET
