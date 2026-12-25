//go:build linux || darwin

package morrow

import _ "embed"

//go:embed image_arm64.elf
var image []byte

const relative = 1027 // R_AARCH64_RELATIVE

// syncCode makes freshly written code visible to instruction fetch.
//
//go:noescape
func syncCode(addr, size uintptr)
