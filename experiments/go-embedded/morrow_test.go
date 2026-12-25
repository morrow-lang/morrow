//go:build (linux || darwin) && (amd64 || arm64)

package morrow

import (
	"bytes"
	"reflect"
	"runtime"
	"runtime/pprof"
	"strings"
	"sync"
	"testing"
	"time"
)

const source = `pub fn fib(n: Int) -> Int { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
pub fn sum(xs: List<Float>) -> Float { let mut t = 0.0
    for x in xs { t += x }
    t }
pub pure fn complete(prefix: String) -> List<String> {
    let words = ["map", "match", "max", "print"]
    words.filter(|word| word.starts_with(prefix))
}
`

var limits = Limits{Fuel: 1_000_000_000, Memory: 1 << 20, Depth: 100}

func compile(t testing.TB) *Program {
	p, err := Compile("main", map[string]string{"main": source})
	if err != nil {
		t.Fatal(err)
	}
	return p
}

func TestCall(t *testing.T) {
	p := compile(t)
	defer p.Close()
	v, _, stats, err := p.Call("fib", []Value{25}, nil, limits)
	if err != nil || v != int64(75025) || stats.Fuel != 2_913_418 {
		t.Fatal(v, stats, err)
	}
	v, text, _, err := p.Call("sum", []Value{[]Value{0.1, 0.2, 0.3}}, nil, limits)
	if err != nil || text != "0.6000000000000001" {
		t.Fatal(v, text, err)
	}
	again, err := Load(p.Encode())
	if err != nil {
		t.Fatal(err)
	}
	defer again.Close()
	v, _, _, err = again.Call("complete", []Value{"ma"}, nil, limits)
	if err != nil || !reflect.DeepEqual(v, []Value{"map", "match", "max"}) {
		t.Fatal(v, err)
	}
	if _, err := Load([]byte("not bytecode")); err == nil {
		t.Fatal("loaded garbage")
	}
}

// Deep nesting exercises the private stack, which Go's 16 KiB thread stacks could not hold.
func TestDeepSource(t *testing.T) {
	for _, n := range []int{50, 5000} {
		src := "pub fn main() -> Int { " + strings.Repeat("(", n) + "1" + strings.Repeat(")", n) + " }"
		p, err := Compile("main", map[string]string{"main": src})
		if err == nil {
			p.Close()
		}
		t.Log(n, err)
	}
}

// Signals, garbage collection and goroutine switches must not disturb a run.
func TestStress(t *testing.T) {
	var profile bytes.Buffer
	if err := pprof.StartCPUProfile(&profile); err != nil {
		t.Fatal(err)
	}
	defer pprof.StopCPUProfile()
	p := compile(t)
	defer p.Close()
	stop := make(chan struct{})
	go func() {
		for {
			select {
			case <-stop:
				return
			default:
				runtime.GC()
				time.Sleep(time.Millisecond)
			}
		}
	}()
	var wg sync.WaitGroup
	for range 32 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for range 100 {
				_ = make([]byte, 1<<16)
				v, _, stats, err := p.Call("fib", []Value{18}, nil, limits)
				if err != nil || v != int64(2584) || stats.Fuel != 100_330 {
					t.Error(v, stats, err)
					return
				}
			}
		}()
	}
	wg.Wait()
	close(stop)
}

func BenchmarkCompile(b *testing.B) {
	for b.Loop() {
		compile(b).Close()
	}
}
func benchmark(b *testing.B, export string, arg Value) {
	p := compile(b)
	defer p.Close()
	for b.Loop() {
		if _, _, _, err := p.Call(export, []Value{arg}, nil, limits); err != nil {
			b.Fatal(err)
		}
	}
}
func BenchmarkFib25(b *testing.B)    { benchmark(b, "fib", 25) }
func BenchmarkComplete(b *testing.B) { benchmark(b, "complete", "ma") }
func BenchmarkLoad(b *testing.B) {
	for b.Loop() {
		if _, err := load(); err != nil {
			b.Fatal(err)
		}
	}
}
