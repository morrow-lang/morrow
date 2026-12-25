//go:build linux || darwin

#include "textflag.h"

// func enter(stack, request, entry uintptr) uint32
// Calls entry(request) with the AAPCS64 convention on a private stack. The image returns
// here even after a panic, with only R20 intact, so SP and R29 are reloaded from the request.
TEXT ·enter(SB), NOSPLIT, $16-28
	MOVD stack+0(FP), R1
	MOVD request+8(FP), R20
	MOVD entry+16(FP), R9
	MOVD RSP, R2
	MOVD R2, 72(R20)
	MOVD R29, 80(R20)
	MOVD R20, R0
	MOVD R1, RSP
	BL   (R9)
	MOVD 72(R20), R2
	MOVD R2, RSP
	MOVD 80(R20), R29
	MOVW R0, ret+24(FP)
	RET

// func syncCode(addr, size uintptr)
TEXT ·syncCode(SB), NOSPLIT, $0-16
	MOVD addr+0(FP), R2
	MOVD size+8(FP), R3
	ADD  R2, R3
	MOVD R2, R0
clean:
	WORD $0xd50b7b20 // dc cvau, x0
	ADD  $16, R0
	CMP  R3, R0
	BLO  clean
	DSB  $0xb
	MOVD R2, R0
inval:
	WORD $0xd50b7520 // ic ivau, x0
	ADD  $16, R0
	CMP  R3, R0
	BLO  inval
	DSB  $0xb
	ISB  $0xf
	RET
