package morrow

import (
	"encoding/json"
	"errors"
	"runtime"
	"strings"
	"testing"
)

func compile(t *testing.T, root string, modules ...[2]string) *Program {
	t.Helper()
	sources := NewSources()
	defer sources.Close()
	for _, m := range modules {
		if err := sources.Add(m[0], m[1]); err != nil {
			t.Fatalf("add %s: %v", m[0], err)
		}
	}
	program, diags, err := sources.Compile(root)
	if err != nil {
		if diags != nil {
			defer diags.Close()
			t.Fatalf("compile: %v: %s", err, diags.JSON())
		}
		t.Fatalf("compile: %v", err)
	}
	return program
}

func instantiate(t *testing.T, linker *Linker, program *Program) *Instance {
	t.Helper()
	instance, err := linker.Instantiate(program)
	if err != nil {
		t.Fatalf("instantiate: %v", err)
	}
	return instance
}

func canonical(t *testing.T, r ValueRef) string {
	t.Helper()
	s, err := r.Canonical()
	if err != nil {
		t.Fatalf("canonical: %v", err)
	}
	return s
}

func TestABIVersion(t *testing.T) {
	if ABIVersion() != HeaderABIVersion || ABIVersion() != 1 {
		t.Fatalf("ABI version %d, header %d", ABIVersion(), HeaderABIVersion)
	}
}

func TestCompileDiagnosticsJSON(t *testing.T) {
	sources := NewSources()
	defer sources.Close()
	if err := sources.Add("main", "pub fn main() -> Int {\n    1.5\n}\n"); err != nil {
		t.Fatal(err)
	}
	if err := sources.Add("bad", "\xff"); !errors.Is(err, ErrUTF8) {
		t.Fatalf("want ErrUTF8, got %v", err)
	}
	program, diags, err := sources.Compile("main")
	if !errors.Is(err, ErrCompile) || program != nil || diags == nil {
		t.Fatalf("want compile error with diagnostics, got %v %v %v", program, diags, err)
	}
	defer diags.Close()
	if diags.Count() < 1 {
		t.Fatalf("no diagnostics")
	}
	json := diags.JSON()
	for _, want := range []string{`"ok":false`, `"module":"main"`, `"line":2`} {
		if !strings.Contains(json, want) {
			t.Errorf("diagnostics JSON %s lacks %s", json, want)
		}
	}
}

func TestBytecodeRoundtrip(t *testing.T) {
	program := compile(t, "main", [2]string{"main", "pub fn main() -> Int {\n    6 * 7\n}\n"})
	image, err := program.Encode()
	program.Close()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := LoadProgram(image[:len(image)/2]); !errors.Is(err, ErrBadBytecode) {
		t.Fatalf("want ErrBadBytecode, got %v", err)
	}
	reloaded, err := LoadProgram(image)
	if err != nil {
		t.Fatal(err)
	}
	defer reloaded.Close()
	if reloaded.LogicalSize() == 0 {
		t.Fatal("empty program")
	}

	linker := NewLinker()
	defer linker.Close()
	instance := instantiate(t, linker, reloaded)
	defer instance.Close()
	vm := NewVM()
	defer vm.Close()

	result, stats, err := vm.Call(instance, "main", nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer result.Close()
	if n, err := result.Ref().Int(); err != nil || n != 42 {
		t.Fatalf("got %d, %v", n, err)
	}
	if stats.FuelUsed == 0 {
		t.Fatal("no fuel used")
	}
	if _, _, err := vm.Call(instance, "missing", nil, nil); !errors.Is(err, ErrNotFound) {
		t.Fatalf("want ErrNotFound, got %v", err)
	}
}

const hostIface = `pub extern fn lookup(key: String) -> Int
pub extern fn fail(msg: String) -> Int
pub extern fn burn(amount: Int) -> Bool
pub extern fn reenter() -> Int
pub extern fn boom() -> Int
`

const hostPlugin = `import host

pub fn sum(a: String, b: String) -> Int {
    host.lookup(a) + host.lookup(b)
}

pub fn explode(msg: String) -> Int {
    host.fail(msg)
}

pub fn burn(amount: Int) -> Bool {
    host.burn(amount)
}

pub fn outer() -> Int {
    host.reenter()
}

pub fn panics() -> Int {
    host.boom()
}

pub fn leaf() -> Int {
    1
}
`

func TestHostCallbacks(t *testing.T) {
	program := compile(t, "plugin", [2]string{"host", hostIface}, [2]string{"plugin", hostPlugin})
	defer program.Close()

	table := map[string]int64{"a": 10, "b": 32}
	lookups := 0
	var vm *VM
	var instance *Instance
	var reentrantErr error

	linker := NewLinker()
	if _, err := linker.Instantiate(program); !errors.Is(err, ErrLink) {
		t.Fatalf("want ErrLink for unbound externs, got %v", err)
	}
	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	must(linker.Bind("host.lookup", func(call *Call, args []ValueRef) (*Value, error) {
		lookups++
		key, err := args[0].Str()
		if err != nil {
			return nil, err
		}
		return Int(table[key]), nil
	}))
	must(linker.Bind("host.fail", func(call *Call, args []ValueRef) (*Value, error) {
		msg, _ := args[0].Str()
		return nil, errors.New(msg)
	}))
	must(linker.Bind("host.burn", func(call *Call, args []ValueRef) (*Value, error) {
		amount, _ := args[0].Int()
		return Bool(call.ChargeFuel(uint64(amount)) == nil), nil
	}))
	must(linker.Bind("host.reenter", func(call *Call, args []ValueRef) (*Value, error) {
		_, _, reentrantErr = vm.Call(instance, "leaf", nil, nil)
		return Int(7), nil
	}))
	must(linker.Bind("host.boom", func(call *Call, args []ValueRef) (*Value, error) {
		panic("kaboom")
	}))
	if err := linker.Bind("host.lookup", func(*Call, []ValueRef) (*Value, error) { return Unit(), nil }); !errors.Is(err, ErrLink) {
		t.Fatalf("want ErrLink for duplicate binding, got %v", err)
	}

	instance = instantiate(t, linker, program)
	vm = NewVM()
	defer vm.Close()

	a, b := MustString("a"), MustString("b")
	defer a.Close()
	defer b.Close()
	result, _, err := vm.Call(instance, "sum", []ValueRef{a.Ref(), b.Ref()}, &DefaultLimits)
	if err != nil {
		t.Fatal(err)
	}
	if got := canonical(t, result.Ref()); got != "42" || lookups != 2 {
		t.Fatalf("sum = %s after %d lookups", got, lookups)
	}
	result.Close()

	// Go errors become HostError traps carrying the error text.
	msg := MustString("disk on fire")
	defer msg.Close()
	_, _, err = vm.Call(instance, "explode", []ValueRef{msg.Ref()}, nil)
	var trap *Trap
	if !errors.As(err, &trap) || !errors.Is(err, ErrTrap) {
		t.Fatalf("want *Trap, got %v", err)
	}
	if trap.Kind != TrapHostError || trap.Message != "disk on fire" || !strings.Contains(trap.JSON, `"trap":"HostError"`) {
		t.Fatalf("unexpected trap %+v", trap)
	}

	// Panics are contained and reported as HostError.
	_, _, err = vm.Call(instance, "panics", nil, nil)
	if !errors.As(err, &trap) || trap.Kind != TrapHostError || !strings.Contains(trap.Message, "kaboom") {
		t.Fatalf("want contained panic, got %v", err)
	}

	// Fuel charged by the host costs exactly that amount.
	zero, some, huge := Int(0), Int(25), Int(1_000_000)
	defer zero.Close()
	defer some.Close()
	defer huge.Close()
	base, baseStats, err := vm.Call(instance, "burn", []ValueRef{zero.Ref()}, &DefaultLimits)
	if err != nil {
		t.Fatal(err)
	}
	base.Close()
	charged, chargedStats, err := vm.Call(instance, "burn", []ValueRef{some.Ref()}, &DefaultLimits)
	if err != nil {
		t.Fatal(err)
	}
	if canonical(t, charged.Ref()) != "true" || chargedStats.FuelUsed != baseStats.FuelUsed+25 {
		t.Fatalf("charged %s, fuel %d vs base %d", canonical(t, charged.Ref()), chargedStats.FuelUsed, baseStats.FuelUsed)
	}
	charged.Close()
	_, _, err = vm.Call(instance, "burn", []ValueRef{huge.Ref()}, &DefaultLimits)
	if !errors.As(err, &trap) || trap.Kind != TrapOutOfFuel {
		t.Fatalf("want OutOfFuel, got %v", err)
	}

	// Re-entering the running VM from a callback is rejected.
	result, _, err = vm.Call(instance, "outer", nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	result.Close()
	if !errors.Is(reentrantErr, ErrReentrant) {
		t.Fatalf("want ErrReentrant, got %v", reentrantErr)
	}

	// Closing the linker and instance deletes every cgo.Handle; force a GC to
	// surface any dangling handle use.
	linker.Close()
	instance.Close()
	runtime.GC()
}

func TestOutOfFuelAndMemoryTraps(t *testing.T) {
	src := `pub fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}

pub fn grow(n: Int) -> List<Int> {
    let mut xs: List<Int> = []
    for i in 0..n {
        xs.push(i)
    }
    xs
}
`
	program := compile(t, "main", [2]string{"main", src})
	defer program.Close()
	linker := NewLinker()
	defer linker.Close()
	instance := instantiate(t, linker, program)
	defer instance.Close()
	vm := NewVM()
	defer vm.Close()
	n := Int(200)
	defer n.Close()
	args := []ValueRef{n.Ref()}

	result, stats, err := vm.Call(instance, "spin", args, &DefaultLimits)
	if err != nil {
		t.Fatal(err)
	}
	result.Close()
	limits := DefaultLimits
	limits.Fuel = stats.FuelUsed - 1
	_, _, err = vm.Call(instance, "spin", args, &limits)
	var trap *Trap
	if !errors.As(err, &trap) || trap.Kind != TrapOutOfFuel || trap.Stats.FuelUsed != limits.Fuel {
		t.Fatalf("want OutOfFuel at %d, got %v (%+v)", limits.Fuel, err, trap)
	}
	if !strings.Contains(trap.JSON, `"trap":"OutOfFuel"`) || !strings.Contains(trap.JSON, `"func":"spin"`) {
		t.Fatalf("trap JSON %s", trap.JSON)
	}

	result, stats, err = vm.Call(instance, "grow", args, &DefaultLimits)
	if err != nil {
		t.Fatal(err)
	}
	if result.Ref().Len() != 200 {
		t.Fatalf("grow len %d", result.Ref().Len())
	}
	result.Close()
	limits = DefaultLimits
	limits.MemoryBytes = stats.MemPeak - 1
	_, _, err = vm.Call(instance, "grow", args, &limits)
	if !errors.As(err, &trap) || trap.Kind != TrapOutOfMemory {
		t.Fatalf("want OutOfMemory, got %v", err)
	}
}

func TestValueRoundtrip(t *testing.T) {
	src := `pub record Point {
    x: Int,
    y: Float,
}

pub enum Shape {
    Circle(Float),
    Dot,
}

pub record All {
    unit: Unit,
    flag: Bool,
    count: Int,
    ratio: Float,
    name: String,
    tags: List<String>,
    scores: Map<String, Int>,
    origin: Point,
    shape: Shape,
    maybe: Option<Int>,
}

pub fn echo(a: All) -> All {
    a
}
`
	const expected = `All((), true, -3, 0.75, "gö", ["p", "q"], ["a": 1, "b": 2], Point(4, 0.0), Shape::Circle(2.5), Some(9))`
	program := compile(t, "main", [2]string{"main", src})
	defer program.Close()
	linker := NewLinker()
	defer linker.Close()
	instance := instantiate(t, linker, program)
	defer instance.Close()
	vm := NewVM()
	defer vm.Close()

	if _, err := Float(1.0 / zero()); !errors.Is(err, ErrNonFinite) {
		t.Fatalf("want ErrNonFinite, got %v", err)
	}
	f := func(v float64) *Value {
		val, err := Float(v)
		if err != nil {
			t.Fatal(err)
		}
		return val
	}

	tags := NewList()
	if err := tags.Push(MustString("p")); err != nil {
		t.Fatal(err)
	}
	if err := tags.Push(MustString("q")); err != nil {
		t.Fatal(err)
	}
	scores := NewMap()
	for _, kv := range []struct {
		k string
		v int64
	}{{"b", 5}, {"a", 1}, {"b", 2}} {
		if err := scores.InsertStr(kv.k, Int(kv.v)); err != nil {
			t.Fatal(err)
		}
	}
	if err := scores.InsertInt(1, Int(1)); !errors.Is(err, ErrType) {
		t.Fatalf("want ErrType for mixed keys, got %v", err)
	}
	origin, err := Record("Point", Int(4), f(-0.0))
	if err != nil {
		t.Fatal(err)
	}
	shape, err := Variant("Shape", "Circle", f(2.5))
	if err != nil {
		t.Fatal(err)
	}
	maybe, err := Variant("Option", "Some", Int(9))
	if err != nil {
		t.Fatal(err)
	}
	all, err := Record("All", Unit(), Bool(true), Int(-3), f(0.75), MustString("gö"), tags, scores, origin, shape, maybe)
	if err != nil {
		t.Fatal(err)
	}
	defer all.Close()
	if got := canonical(t, all.Ref()); got != expected {
		t.Fatalf("built %s", got)
	}

	result, _, err := vm.Call(instance, "echo", []ValueRef{all.Ref()}, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer result.Close()
	r := result.Ref()
	if got := canonical(t, r); got != expected {
		t.Fatalf("echo %s", got)
	}
	if r.Kind() != KindRecord || r.Len() != 10 {
		t.Fatalf("kind %d len %d", r.Kind(), r.Len())
	}
	if name, _ := r.TypeName(); name != "All" {
		t.Fatalf("type name %q", name)
	}
	field := func(i int) ValueRef {
		v, ok := r.Field(i)
		if !ok {
			t.Fatalf("missing field %d", i)
		}
		return v
	}
	if field(0).Kind() != KindUnit {
		t.Fatal("unit")
	}
	if v, _ := field(1).Bool(); !v {
		t.Fatal("bool")
	}
	if v, _ := field(2).Int(); v != -3 {
		t.Fatal("int")
	}
	if v, _ := field(3).Float(); v != 0.75 {
		t.Fatal("float")
	}
	if v, _ := field(4).Str(); v != "gö" {
		t.Fatal("string")
	}
	if _, err := field(4).Int(); !errors.Is(err, ErrType) {
		t.Fatalf("want ErrType, got %v", err)
	}
	if v, ok := field(5).Index(1); !ok || v.String() != `"q"` {
		t.Fatal("list")
	}
	if _, ok := field(5).Index(2); ok {
		t.Fatal("list out of range")
	}
	key, val, err := field(6).MapEntry(1)
	if err != nil || !key.IsString || key.String != "b" || val.String() != "2" {
		t.Fatalf("map entry %+v %v %v", key, val, err)
	}
	if _, _, err := field(6).MapEntry(2); !errors.Is(err, ErrNotFound) {
		t.Fatalf("want ErrNotFound, got %v", err)
	}
	if v, _ := field(8).VariantName(); v != "Circle" {
		t.Fatal("variant")
	}
	if _, ok := r.Field(10); ok {
		t.Fatal("field out of range")
	}
}

// zero hides the constant from the compiler so 1/zero() is +Inf at run time.
func zero() float64 { return 0 }

const deferredIface = `pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
`

const deferredPlugin = `import host

pub fn sum(a: String, b: String) -> Int {
    host.log(a)
    host.lookup(a) + host.lookup(b)
}

pub fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}
`

func TestSchemaAndReachesJSON(t *testing.T) {
	program := compile(t, "plugin", [2]string{"host", deferredIface}, [2]string{"plugin", deferredPlugin})
	defer program.Close()

	reaches, err := program.ReachesJSON("sum")
	if err != nil || string(reaches) != `["host.log","host.lookup"]` {
		t.Fatalf("reaches sum: %s %v", reaches, err)
	}
	names, err := program.Reaches("spin")
	if err != nil || len(names) != 0 {
		t.Fatalf("reaches spin: %v %v", names, err)
	}
	if _, err := program.ReachesJSON("missing"); !errors.Is(err, ErrNotFound) {
		t.Fatalf("want ErrNotFound, got %v", err)
	}

	raw, err := program.SchemaJSON()
	if err != nil {
		t.Fatal(err)
	}
	var schema struct {
		SchemaVersion int    `json:"schema_version"`
		ProgramSHA256 string `json:"program_sha256"`
		Exports       []struct {
			Name    string   `json:"name"`
			Params  []string `json:"params"`
			Returns string   `json:"returns"`
			MayCall []string `json:"may_call"`
		} `json:"exports"`
		Externs []struct {
			Name    string   `json:"name"`
			Params  []string `json:"params"`
			Returns string   `json:"returns"`
		} `json:"externs"`
	}
	if err := json.Unmarshal(raw, &schema); err != nil {
		t.Fatalf("schema is not JSON: %v: %s", err, raw)
	}
	if schema.SchemaVersion != 1 || len(schema.ProgramSHA256) != 64 {
		t.Fatalf("bad header: %s", raw)
	}
	if len(schema.Exports) != 2 || schema.Exports[0].Name != "spin" || schema.Exports[1].Name != "sum" {
		t.Fatalf("bad exports: %s", raw)
	}
	if got := strings.Join(schema.Exports[1].MayCall, ","); got != "host.log,host.lookup" {
		t.Fatalf("sum may_call = %q", got)
	}
	if len(schema.Externs) != 2 || schema.Externs[1].Name != "host.lookup" || schema.Externs[1].Returns != "Int" {
		t.Fatalf("bad externs: %s", raw)
	}
}

func TestSteppedRunMatchesBlockingCall(t *testing.T) {
	program := compile(t, "plugin", [2]string{"host", deferredIface}, [2]string{"plugin", deferredPlugin})
	defer program.Close()
	linker := NewLinker()
	defer linker.Close()
	for _, name := range []string{"host.lookup", "host.log"} {
		if err := linker.Defer(name); err != nil {
			t.Fatal(err)
		}
	}
	instance := instantiate(t, linker, program)
	defer instance.Close()
	vm := NewVM()
	defer vm.Close()

	n := Int(400)
	defer n.Close()
	want, wantStats, err := vm.Call(instance, "spin", []ValueRef{n.Ref()}, &DefaultLimits)
	if err != nil {
		t.Fatal(err)
	}
	defer want.Close()

	for _, slice := range []uint64{0, 1, 25, 1 << 62} {
		if err := vm.Start(instance, "spin", []ValueRef{n.Ref()}, &DefaultLimits); err != nil {
			t.Fatal(err)
		}
		if err := vm.Start(instance, "spin", []ValueRef{n.Ref()}, nil); !errors.Is(err, ErrReentrant) {
			t.Fatalf("want ErrReentrant for a second run, got %v", err)
		}
		slices := 0
		for {
			slices++
			kind, value, stats, err := vm.Resume(slice)
			if err != nil {
				t.Fatal(err)
			}
			if kind == StepYielded {
				continue
			}
			if kind != StepDone {
				t.Fatalf("unexpected step %v", kind)
			}
			if canonical(t, value.Ref()) != "400" || stats != wantStats {
				t.Fatalf("slice %d: got %s %+v, want %+v", slice, value.Ref(), stats, wantStats)
			}
			value.Close()
			break
		}
		if slice <= 25 && slices < 10 {
			t.Fatalf("slice %d finished in only %d slices", slice, slices)
		}
	}

	// A trap mid-run matches the blocking trap exactly.
	tight := Limits{Fuel: 200, MemoryBytes: DefaultLimits.MemoryBytes, CallDepth: 64}
	_, _, blockingErr := vm.Call(instance, "spin", []ValueRef{n.Ref()}, &tight)
	var blockingTrap *Trap
	if !errors.As(blockingErr, &blockingTrap) {
		t.Fatalf("want trap, got %v", blockingErr)
	}
	if err := vm.Start(instance, "spin", []ValueRef{n.Ref()}, &tight); err != nil {
		t.Fatal(err)
	}
	for {
		kind, _, stats, err := vm.Resume(7)
		if err == nil && kind == StepYielded {
			continue
		}
		var trap *Trap
		if !errors.As(err, &trap) || trap.Kind != TrapOutOfFuel || stats != blockingTrap.Stats {
			t.Fatalf("want OutOfFuel with %+v, got %v %+v", blockingTrap.Stats, err, stats)
		}
		break
	}

	// Cancel mid-run leaves an idle, reusable VM.
	if err := vm.Start(instance, "spin", []ValueRef{n.Ref()}, nil); err != nil {
		t.Fatal(err)
	}
	if kind, _, _, err := vm.Resume(5); err != nil || kind != StepYielded {
		t.Fatalf("want a yield, got %v %v", kind, err)
	}
	vm.Cancel()
	vm.Cancel()
	if _, _, _, err := vm.Resume(5); !errors.Is(err, ErrInvalidArg) {
		t.Fatalf("want ErrInvalidArg after cancel, got %v", err)
	}
}

// TestDeferredHostCallsInPureGo drives a plugin whose externs are all answered
// by plain Go code, without a single cgo callback. Replies are computed on
// other goroutines, as a host would for slow I/O, and delivered on the VM's
// goroutine.
func TestDeferredHostCallsInPureGo(t *testing.T) {
	program := compile(t, "plugin", [2]string{"host", deferredIface}, [2]string{"plugin", deferredPlugin})
	defer program.Close()
	linker := NewLinker()
	defer linker.Close()
	for _, name := range []string{"host.lookup", "host.log"} {
		if err := linker.Defer(name); err != nil {
			t.Fatal(err)
		}
	}
	if err := linker.Defer("host.log"); !errors.Is(err, ErrLink) {
		t.Fatalf("want ErrLink for a duplicate, got %v", err)
	}
	if err := linker.Bind("host.log", func(*Call, []ValueRef) (*Value, error) { return Unit(), nil }); !errors.Is(err, ErrLink) {
		t.Fatalf("want ErrLink for binding a deferred name, got %v", err)
	}
	instance := instantiate(t, linker, program)
	vm := NewVM()
	defer vm.Close()

	a, b := MustString("a"), MustString("b")
	defer a.Close()
	defer b.Close()
	args := []ValueRef{a.Ref(), b.Ref()}

	// The blocking API cannot answer deferred externs.
	if _, _, err := vm.Call(instance, "sum", args, nil); err == nil {
		t.Fatal("blocking call to a deferred extern succeeded")
	} else if trap := (*Trap)(nil); !errors.As(err, &trap) || trap.Kind != TrapHostError {
		t.Fatalf("want HostError trap, got %v", err)
	}

	if err := vm.Start(instance, "sum", args, &DefaultLimits); err != nil {
		t.Fatal(err)
	}
	// The run keeps the instance alive on its own.
	instance.Close()

	table := map[string]int64{"a": 10, "b": 32}
	var logged []string
	type reply struct {
		value *Value
		err   error
	}
	for {
		kind, value, stats, err := vm.Resume(1000)
		if err != nil {
			t.Fatal(err)
		}
		if kind == StepYielded {
			continue
		}
		if kind == StepDone {
			defer value.Close()
			if got := canonical(t, value.Ref()); got != "42" {
				t.Fatalf("sum = %s", got)
			}
			if stats.FuelUsed == 0 {
				t.Fatal("no fuel recorded")
			}
			break
		}
		name, callArgs, err := vm.PendingCall()
		if err != nil {
			t.Fatal(err)
		}
		key, err := callArgs[0].Str()
		if err != nil {
			t.Fatal(err)
		}
		done := make(chan reply)
		go func() {
			switch name {
			case "host.log":
				logged = append(logged, key)
				done <- reply{value: Unit()}
			case "host.lookup":
				done <- reply{value: Int(table[key])}
			default:
				done <- reply{err: errors.New("unknown extern " + name)}
			}
		}()
		r := <-done
		if r.err != nil {
			t.Fatal(r.err)
		}
		if _, _, _, err := vm.Resume(1); !errors.Is(err, ErrInvalidArg) {
			t.Fatalf("want ErrInvalidArg while a reply is pending, got %v", err)
		}
		if err := vm.Provide(r.value, 0); err != nil {
			t.Fatal(err)
		}
	}
	if strings.Join(logged, ",") != "a" {
		t.Fatalf("logged %v", logged)
	}

	instance = instantiate(t, linker, program)
	defer instance.Close()
	waitForCall := func() {
		t.Helper()
		if err := vm.Start(instance, "sum", args, nil); err != nil {
			t.Fatal(err)
		}
		if kind, _, _, err := vm.Resume(1 << 62); err != nil || kind != StepHostCall {
			t.Fatalf("want a host call, got %v %v", kind, err)
		}
	}

	// A Go-side failure ends the run; the next Resume returns the trap.
	waitForCall()
	if err := vm.ProvideError("log is full"); !errors.Is(err, ErrTrap) {
		t.Fatalf("want ErrTrap, got %v", err)
	}
	var trap *Trap
	if _, _, _, err := vm.Resume(1); !errors.As(err, &trap) || trap.Kind != TrapHostError || trap.Message != "log is full" {
		t.Fatalf("want HostError trap, got %v", err)
	}

	// A reply of the wrong type traps with HostTypeMismatch.
	waitForCall()
	if err := vm.Provide(Bool(true), 0); !errors.Is(err, ErrTrap) {
		t.Fatalf("want ErrTrap, got %v", err)
	}
	if _, _, _, err := vm.Resume(1); !errors.As(err, &trap) || trap.Kind != TrapHostTypeMismatch {
		t.Fatalf("want HostTypeMismatch trap, got %v", err)
	}

	// Cancel drops a pending call.
	waitForCall()
	vm.Cancel()
	if _, _, err := vm.PendingCall(); !errors.Is(err, ErrInvalidArg) {
		t.Fatalf("want ErrInvalidArg after cancel, got %v", err)
	}
	if err := vm.Provide(Unit(), 0); !errors.Is(err, ErrInvalidArg) {
		t.Fatalf("want ErrInvalidArg without a pending call, got %v", err)
	}
}

func TestRecordAndReplay(t *testing.T) {
	program := compile(t, "plugin", [2]string{"host", deferredIface}, [2]string{"plugin", deferredPlugin})
	defer program.Close()

	linker := NewLinker()
	defer linker.Close()
	if err := linker.Defer("host.log"); err != nil {
		t.Fatal(err)
	}
	if err := linker.Defer("host.lookup"); err != nil {
		t.Fatal(err)
	}
	instance := instantiate(t, linker, program)
	defer instance.Close()

	vm := NewVM()
	defer vm.Close()
	if _, err := vm.TakeTranscriptJSON(); !errors.Is(err, ErrNotFound) {
		t.Fatalf("want ErrNotFound before recording, got %v", err)
	}
	if err := vm.SetRecording(true); err != nil {
		t.Fatal(err)
	}
	a, b := MustString("a"), MustString("b")
	defer a.Close()
	defer b.Close()
	if err := vm.Start(instance, "sum", []ValueRef{a.Ref(), b.Ref()}, nil); err != nil {
		t.Fatal(err)
	}
	for {
		kind, val, _, err := vm.Resume(1000)
		if err != nil {
			t.Fatal(err)
		}
		if kind == StepDone {
			if got := canonical(t, val.Ref()); got != "42" {
				t.Fatalf("sum = %s", got)
			}
			val.Close()
			break
		}
		if kind == StepHostCall {
			name, callArgs, err := vm.PendingCall()
			if err != nil {
				t.Fatal(err)
			}
			if name == "host.log" {
				if err := vm.Provide(Unit(), 0); err != nil {
					t.Fatal(err)
				}
			} else {
				k, err := callArgs[0].Str()
				if err != nil {
					t.Fatal(err)
				}
				v := int64(32)
				if k == "a" {
					v = 10
				}
				if err := vm.Provide(Int(v), 0); err != nil {
					t.Fatal(err)
				}
			}
		}
	}

	transcript, err := vm.TakeTranscriptJSON()
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(transcript), `"export":"sum"`) {
		t.Fatalf("unexpected transcript: %s", transcript)
	}
	if _, err := vm.TakeTranscriptJSON(); !errors.Is(err, ErrNotFound) {
		t.Fatalf("want ErrNotFound after take, got %v", err)
	}
	report, err := program.ReplayJSON(transcript)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(report), `"ok":true`) {
		t.Fatalf("unexpected replay report: %s", report)
	}
}
