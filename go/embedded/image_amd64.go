//go:build linux || darwin

package morrow

import _ "embed"

//go:embed image_amd64.elf
var image []byte

const relative = 8 // R_X86_64_RELATIVE

func syncCode(addr, size uintptr) {} // amd64 keeps instruction and data caches coherent
