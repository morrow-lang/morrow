//go:build (linux || darwin) && (amd64 || arm64)

package morrow

import (
	"bytes"
	"debug/elf"
	"encoding/binary"
	"errors"
	"fmt"
	"runtime"
	"syscall"
	"unsafe"
)

// load maps the image, applies its base relocations, then makes each segment either
// writable or executable, never both.
func (e *engine) load() (entry uintptr, err error) {
	f, err := elf.NewFile(bytes.NewReader(image))
	if err != nil {
		return 0, err
	}
	page := uint64(syscall.Getpagesize())
	up := func(n uint64) uint64 { return (n + page - 1) &^ (page - 1) }
	var size uint64
	for _, p := range f.Progs {
		if p.Type == elf.PT_LOAD {
			size = max(size, up(p.Vaddr+p.Memsz))
		}
	}
	flags := 0
	if runtime.GOOS == "darwin" {
		flags = 0x800 // MAP_JIT, which signed apps need for code that isn't part of their signature
	}
	mem, err := e.reserve(int(size), flags)
	if flags != 0 && errors.Is(err, syscall.EINVAL) {
		return 0, fmt.Errorf("reserve image: %w (an app signed with the hardened runtime needs the entitlement com.apple.security.cs.allow-jit)", err)
	}
	if err != nil {
		return 0, fmt.Errorf("reserve image: %w", err)
	}
	base := uint64(uintptr(unsafe.Pointer(&mem[0])))
	for _, p := range f.Progs {
		if p.Type == elf.PT_LOAD {
			copy(mem[p.Vaddr:p.Vaddr+p.Filesz], image[p.Off:p.Off+p.Filesz])
		}
	}
	for _, s := range f.Sections {
		if s.Type != elf.SHT_RELA {
			continue
		}
		relocs, err := s.Data()
		if err != nil {
			return 0, err
		}
		for ; len(relocs) >= 24; relocs = relocs[24:] {
			if kind := uint32(binary.LittleEndian.Uint64(relocs[8:])); kind != relative {
				return 0, fmt.Errorf("unexpected relocation %d", kind)
			}
			at, addend := binary.LittleEndian.Uint64(relocs), binary.LittleEndian.Uint64(relocs[16:])
			binary.LittleEndian.PutUint64(mem[at:], base+addend)
		}
	}
	for _, p := range f.Progs {
		if p.Type != elf.PT_LOAD || p.Flags&elf.PF_W != 0 {
			continue
		}
		lo, hi := p.Vaddr&^(page-1), up(p.Vaddr+p.Memsz)
		prot := syscall.PROT_READ
		if p.Flags&elf.PF_X != 0 {
			prot |= syscall.PROT_EXEC
		}
		if err := syscall.Mprotect(mem[lo:hi], prot); err != nil {
			return 0, fmt.Errorf("protect image: %w", err)
		}
		if p.Flags&elf.PF_X != 0 {
			syncCode(uintptr(base+lo), uintptr(hi-lo))
		}
	}
	return uintptr(base + f.Entry), nil
}
