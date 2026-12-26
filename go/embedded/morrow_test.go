//go:build (linux || darwin) && (amd64 || arm64)

package morrow

import (
	"bytes"
	"context"
	"errors"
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
pub fn spin() -> Int { let mut n = 0
    while true { n = 1 - n }
    n }
pub fn hoard() -> Int { let mut xs = ["x"]
    while true { xs.push(f"{xs.len()} is a string on the heap") }
    0 }
pub fn big() -> String { let mut s = "x"
    for _ in 0..24 { s = s + s }
    s }
`

var (
	ctx    = context.Background()
	limits = Limits{Fuel: 1_000_000_000, MemoryBytes: 1 << 20, CallDepth: 100}
)

func compile(t testing.TB) *Program {
	t.Helper()
	p, err := Compile("main", map[string]string{"main": source})
	if err != nil {
		t.Fatal(err)
	}
	return p
}

func TestCall(t *testing.T) {
	p := compile(t)
	defer p.Close()
	r, err := p.Call(ctx, "fib", []Value{25}, nil, limits)
	if err != nil || r.Value != int64(75025) || r.Stats.FuelUsed != 2_913_418 {
		t.Fatal(r, err)
	}
	r, err = p.Call(ctx, "sum", []Value{[]Value{0.1, 0.2, 0.3}}, nil, limits)
	if err != nil || r.Text != "0.6000000000000001" {
		t.Fatal(r, err)
	}
	again, err := Load(p.Encode())
	if err != nil {
		t.Fatal(err)
	}
	defer again.Close()
	r, err = again.Call(ctx, "complete", []Value{"ma"}, nil, DefaultLimits)
	if err != nil || !reflect.DeepEqual(r.Value, []Value{"map", "match", "max"}) {
		t.Fatal(r, err)
	}
}

func TestErrors(t *testing.T) {
	if _, err := Load([]byte("not bytecode")); err == nil {
		t.Error("loaded garbage")
	}
	_, err := Compile("main", map[string]string{"main": "pub fn main() -> Int {\n  true\n}"})
	var bad *CompileError
	if !errors.As(err, &bad) || len(bad.Diagnostics) != 1 || bad.Diagnostics[0].Line != 2 || bad.Diagnostics[0].Module != "main" {
		t.Errorf("%v", err)
	}
	p := compile(t)
	if _, err := p.Call(ctx, "missing", nil, nil, limits); err == nil || !strings.Contains(err.Error(), "missing") {
		t.Error(err)
	}
	_, err = p.Call(ctx, "spin", nil, nil, DefaultLimits)
	var trap *Trap
	if !errors.As(err, &trap) || trap.Kind != "OutOfFuel" || trap.Message == "" || trap.Stats.FuelUsed != DefaultLimits.Fuel {
		t.Error(err)
	}
	p.Close()
	p.Close()
	if _, err := p.Call(ctx, "fib", []Value{1}, nil, limits); !errors.Is(err, ErrClosed) {
		t.Error(err)
	}
}

func TestCancel(t *testing.T) {
	p := compile(t)
	ctx, cancel := context.WithTimeout(ctx, 20*time.Millisecond)
	defer cancel()
	time.AfterFunc(5*time.Millisecond, p.Close) // waits for the run, and doesn't disturb it
	start := time.Now()
	_, err := p.Call(ctx, "spin", nil, nil, Limits{Fuel: 1 << 60, MemoryBytes: 1 << 20, CallDepth: 9})
	if !errors.Is(err, context.DeadlineExceeded) || time.Since(start) > 5*time.Second {
		t.Error(err, time.Since(start))
	}
	if len(p.loaded) != 0 {
		t.Error("the closed program is still loaded")
	}
}

const again = `pub extern fn again(n: Int) -> Int`
const nested = `import go
pub fn down(n: Int) -> Int { if n == 0 { 0 } else { 1 + go.again(n - 1) } }
`

// A host function may call Morrow, even when every engine is busy.
func TestNestedHostCalls(t *testing.T) {
	p, err := Compile("main", map[string]string{"main": nested, "go": again})
	if err != nil {
		t.Fatal(err)
	}
	defer p.Close()
	hosts := map[string]HostFunc{}
	hosts["go.again"] = func(ctx context.Context, args []Value) (Value, uint64, error) {
		r, err := p.Call(ctx, "down", args, hosts, limits)
		if err != nil {
			return nil, 0, err
		}
		return r.Value, 0, nil
	}
	r, err := p.Call(ctx, "down", []Value{100}, hosts, limits)
	if err != nil || r.Value != int64(100) {
		t.Fatal(r, err)
	}
	if _, err := p.Call(ctx, "down", []Value{1}, nil, limits); err == nil {
		t.Error("called a missing host function")
	}
	hosts["go.again"] = func(context.Context, []Value) (Value, uint64, error) { return struct{}{}, 0, nil }
	if _, err := p.Call(ctx, "down", []Value{1}, hosts, limits); err == nil {
		t.Error("accepted a Go struct")
	}
}

func working(t *testing.T, p *Program) {
	t.Helper()
	r, err := p.Call(ctx, "fib", []Value{10}, nil, limits)
	if err != nil || r.Value != int64(55) {
		t.Fatal(r, err)
	}
}

// A panic or an exhausted arena must end the affected runs, not the process.
func TestEngineFailure(t *testing.T) {
	p := compile(t)
	defer p.Close()
	for range 20 {
		e, err := acquire()
		if err != nil {
			t.Fatal(err)
		}
		if _, err := p.open(e); err != nil {
			t.Fatal(err)
		}
		if _, _, _, err := e.do(request{op: opPanic}, nil); err != ErrEngine {
			t.Fatal(err)
		}
		if _, _, _, err := e.do(request{op: opCompile}, nil); err != ErrEngine {
			t.Fatal("a stopped engine answered:", err)
		}
		p.done(e)
		e.release()
		working(t, p)
	}
	pool.engines, arenaSize = nil, 64<<20
	defer func() { pool.engines, arenaSize = nil, 1<<30 }()
	_, err := p.Call(ctx, "hoard", nil, nil, Limits{Fuel: 1 << 60, MemoryBytes: 1 << 40, CallDepth: 9})
	if !errors.Is(err, ErrEngine) {
		t.Fatal(err)
	}
	working(t, p)
}

// An idle engine returns a large run's memory, and its programs load again elsewhere.
func TestLargeRun(t *testing.T) {
	p, idle := compile(t), compile(t)
	defer p.Close()
	for range 3 {
		working(t, idle)
		_, err := p.Call(ctx, "hoard", nil, nil, Limits{Fuel: 1 << 60, MemoryBytes: 1 << 40, CallDepth: 9})
		var trap *Trap
		if !errors.As(err, &trap) || trap.Kind != "OutOfMemory" {
			t.Fatal(err)
		}
		// The engine also keeps its reply buffer, so a large reply must not stay either.
		r, err := p.Call(ctx, "big", nil, nil, Limits{Fuel: 1 << 60, MemoryBytes: 1 << 40, CallDepth: 9})
		if err != nil || len(r.Value.(string)) != 1<<24 {
			t.Fatal(err)
		}
		for _, e := range pool.engines {
			if e.spare.Load() > keepSpare {
				t.Errorf("kept an idle engine with %d MiB free", e.spare.Load()>>20)
			}
		}
		working(t, p)
		if len(p.loaded) > len(pool.engines) {
			t.Error("the program remembers discarded engines")
		}
	}
	idle.Close() // its engine may be gone
}

// Runs overlap: each call waits in its host function until all of them have started.
func TestParallel(t *testing.T) {
	p, err := Compile("main", map[string]string{"main": nested, "go": again})
	if err != nil {
		t.Fatal(err)
	}
	defer p.Close()
	const n = 40
	var started, finished sync.WaitGroup
	started.Add(n)
	hosts := map[string]HostFunc{"go.again": func(context.Context, []Value) (Value, uint64, error) {
		started.Done()
		started.Wait()
		return 1, 0, nil
	}}
	for range n {
		finished.Add(1)
		go func() {
			defer finished.Done()
			if r, err := p.Call(ctx, "down", []Value{1}, hosts, limits); err != nil || r.Value != int64(2) {
				t.Error(r, err)
			}
		}()
	}
	finished.Wait()
	if got, most := len(pool.engines), runtime.GOMAXPROCS(0); got > most {
		t.Errorf("%d engines for %d CPUs", got, most)
	}
}

// Deep nesting exercises the private stack, which Go's 16 KiB thread stacks could not hold.
func TestDeepSource(t *testing.T) {
	for _, pair := range []string{"()", "[]", "{}", "!", "-"} {
		for _, n := range []int{50, 5000, 400_000} {
			src := "pub fn main() -> Int { " + strings.Repeat(pair[:1], n) + "1" + strings.Repeat(pair[1:], n) + " }"
			p, err := Compile("main", map[string]string{"main": src})
			if errors.Is(err, ErrEngine) {
				t.Errorf("%d of %s: %v", n, pair, err)
			} else if err == nil {
				p.Close()
			}
		}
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
				r, err := p.Call(ctx, "fib", []Value{18}, nil, limits)
				if err != nil || r.Value != int64(2584) || r.Stats.FuelUsed != 100_330 {
					t.Error(r, err)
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
		if _, err := p.Call(ctx, export, []Value{arg}, nil, limits); err != nil {
			b.Fatal(err)
		}
	}
}
func BenchmarkFib25(b *testing.B)    { benchmark(b, "fib", 25) }
func BenchmarkComplete(b *testing.B) { benchmark(b, "complete", "ma") }
func BenchmarkParallelFib25(b *testing.B) {
	p := compile(b)
	defer p.Close()
	b.RunParallel(func(pb *testing.PB) {
		for pb.Next() {
			if _, err := p.Call(ctx, "fib", []Value{25}, nil, limits); err != nil {
				b.Error(err)
			}
		}
	})
}
func BenchmarkStartEngine(b *testing.B) {
	for b.Loop() {
		e, err := newEngine()
		if err != nil {
			b.Fatal(err)
		}
		e.unmap()
	}
}
