//go:build (linux || darwin) && (amd64 || arm64)

package morrow

import (
	"bytes"
	"debug/elf"
	"encoding/binary"
	"errors"
	"fmt"
	"runtime"
	"sync"
	"syscall"
	"unsafe"
)

type loadSegment struct {
	vaddr, off, filesz, memsz uint64
	writable, executable      bool
}

type relocEntry struct {
	at, addend uint64
}

type parsedImage struct {
	size   int
	entry  uint64
	segs   []loadSegment
	relocs []relocEntry
	err    error
}

var (
	imageOnce sync.Once
	parsed    parsedImage
)

func parseImage() *parsedImage {
	imageOnce.Do(func() {
		f, err := elf.NewFile(bytes.NewReader(image))
		if err != nil {
			parsed.err = err
			return
		}
		page := uint64(syscall.Getpagesize())
		up := func(n uint64) uint64 { return (n + page - 1) &^ (page - 1) }
		var size uint64
		for _, p := range f.Progs {
			if p.Type == elf.PT_LOAD {
				size = max(size, up(p.Vaddr+p.Memsz))
				parsed.segs = append(parsed.segs, loadSegment{
					vaddr:      p.Vaddr,
					off:        p.Off,
					filesz:     p.Filesz,
					memsz:      p.Memsz,
					writable:   p.Flags&elf.PF_W != 0,
					executable: p.Flags&elf.PF_X != 0,
				})
			}
		}
		for _, s := range f.Sections {
			if s.Type != elf.SHT_RELA {
				continue
			}
			raw := image[s.Offset : s.Offset+s.Size]
			for ; len(raw) >= 24; raw = raw[24:] {
				if kind := uint32(binary.LittleEndian.Uint64(raw[8:])); kind != relative {
					parsed.err = fmt.Errorf("unexpected relocation %d", kind)
					return
				}
				parsed.relocs = append(parsed.relocs, relocEntry{
					at:     binary.LittleEndian.Uint64(raw),
					addend: binary.LittleEndian.Uint64(raw[16:]),
				})
			}
		}
		parsed.size = int(size)
		parsed.entry = f.Entry
	})
	return &parsed
}

// load maps the image, applies its base relocations, then makes each segment either
// writable or executable, never both.
func (e *engine) load() (entry uintptr, err error) {
	img := parseImage()
	if img.err != nil {
		return 0, img.err
	}
	page := uint64(syscall.Getpagesize())
	up := func(n uint64) uint64 { return (n + page - 1) &^ (page - 1) }
	flags := 0
	if runtime.GOOS == "darwin" {
		flags = 0x800 // MAP_JIT, which signed apps need for code that isn't part of their signature
	}
	mem, err := e.reserve(img.size, flags)
	if flags != 0 && errors.Is(err, syscall.EINVAL) {
		return 0, fmt.Errorf("reserve image: %w (an app signed with the hardened runtime needs the entitlement com.apple.security.cs.allow-jit)", err)
	}
	if err != nil {
		return 0, fmt.Errorf("reserve image: %w", err)
	}
	base := uint64(uintptr(unsafe.Pointer(&mem[0])))
	for _, s := range img.segs {
		copy(mem[s.vaddr:s.vaddr+s.filesz], image[s.off:s.off+s.filesz])
	}
	for _, r := range img.relocs {
		binary.LittleEndian.PutUint64(mem[r.at:], base+r.addend)
	}
	for _, s := range img.segs {
		if s.writable {
			continue
		}
		lo, hi := s.vaddr&^(page-1), up(s.vaddr+s.memsz)
		prot := syscall.PROT_READ
		if s.executable {
			prot |= syscall.PROT_EXEC
		}
		if err := syscall.Mprotect(mem[lo:hi], prot); err != nil {
			return 0, fmt.Errorf("protect image: %w", err)
		}
		if s.executable {
			syncCode(uintptr(base+lo), uintptr(hi-lo))
		}
	}
	return uintptr(base + img.entry), nil
}
