package kitchen

import (
	"errors"
	"os"
	"testing"

	morrow "github.com/morrow-lang/morrow/go"
)

type host struct{ logs []string }

func (h *host) Lookup(key string, limit int64) (MorrowResult[Item, string], error) {
	if key == "missing" {
		return MorrowErr[Item, string]("no such key"), nil
	}
	return MorrowOk[Item, string](Item{Class: key, Func: limit, Var: []string{"x"}}), nil
}
func (h *host) Log(message string) error { h.logs = append(h.logs, message); return nil }
func (h *host) Nested(value MorrowOption[*int64]) (*MorrowUnit, error) {
	if value.Valid && value.Value == nil {
		return &MorrowUnit{}, nil
	}
	return nil, nil
}
func (h *host) Scores() (map[string]int64, error) { return map[string]int64{"b": 2, "a": 1}, nil }
func (h *host) Paint(color Color, shape Shape) ([]Color, error) {
	return []Color{color, ColorRed}, nil
}

func load(t *testing.T, plugin string) *morrow.Program {
	t.Helper()
	iface, err := os.ReadFile(os.Getenv("KITCHEN_IFACE"))
	if err != nil {
		t.Fatal(err)
	}
	src, err := os.ReadFile(plugin)
	if err != nil {
		t.Fatal(err)
	}
	s := morrow.NewSources()
	defer s.Close()
	_ = s.Add("kitchen", string(iface))
	_ = s.Add("plugin", string(src))
	p, _, err := s.Compile("plugin")
	if err != nil {
		t.Fatal(err)
	}
	return p
}

func TestBlocking(t *testing.T) {
	p := load(t, os.Getenv("KITCHEN_PLUGIN"))
	defer p.Close()
	h := &host{}
	inst, err := Instantiate(p, h)
	if err != nil {
		t.Fatal(err)
	}
	defer inst.Close()
	vm := morrow.NewVM()
	defer vm.Close()
	inner := int64(7)
	item := Item{Class: "k", Func: 3, Interface: MorrowSome[*int64](nil), From: map[int64]float64{2: 0.5, 1: 1.5}, With: 9223372036854775807}
	out, _, err := Run(vm, inst, nil, item, ShapeTagged{F0: item, F1: []string{"t"}})
	if err != nil {
		t.Fatal(err)
	}
	if out.IsErr {
		t.Fatalf("guest err %v", out.Err)
	}
	r := out.Ok
	if r.Color != ColorBlue || r.Big != 9223372036854775807 || r.Ratio != 0.25 || r.UnitOpt == nil {
		t.Fatalf("bad report %+v", r)
	}
	if !r.Maybe.Valid || r.Maybe.Value != nil {
		t.Fatalf("Some(None) collapsed: %+v", r.Maybe)
	}
	if r.Outcome.IsErr || r.Outcome.Ok.Class != "k" || r.Outcome.Ok.Func != 3 {
		t.Fatalf("outcome %+v", r.Outcome)
	}
	if v := r.Nested[0]["a"]; v == nil || *v != 1 {
		t.Fatalf("nested %+v", r.Nested)
	}
	if r.Nested[0]["b"] != nil {
		t.Fatal("expected None")
	}
	if _, ok := r.Shape.(ShapeTagged); !ok {
		t.Fatalf("shape %#v", r.Shape)
	}
	if len(h.logs) != 1 {
		t.Fatal("log not called")
	}
	for _, in := range []MorrowOption[*int64]{MorrowNone[*int64](), MorrowSome[*int64](nil), MorrowSome(&inner)} {
		got, _, err := Echo(vm, inst, nil, in, ColorGreen)
		if err != nil {
			t.Fatal(err)
		}
		if got.Valid != in.Valid || (got.Value == nil) != (in.Value == nil) || (got.Value != nil && *got.Value != 7) {
			t.Fatalf("echo %+v -> %+v", in, got)
		}
	}
	big, _, err := Biggest(vm, inst, nil)
	if err != nil || big != -9223372036854775808 {
		t.Fatalf("biggest %d %v", big, err)
	}
	if _, _, err := Touch(vm, inst, nil, MorrowUnit{}, &MorrowUnit{}); err != nil {
		t.Fatal(err)
	}
	// A guest Err travels as a value; a host error becomes a trap.
	item.Class = "missing"
	out, _, err = Run(vm, inst, nil, item, ShapeEmpty{})
	if err != nil || out.IsErr || !out.Ok.Outcome.IsErr || out.Ok.Outcome.Err != "no such key" {
		t.Fatalf("guest err %+v %v", out, err)
	}
	if _, _, err := Run(vm, inst, nil, item, nil); err == nil {
		t.Fatal("nil enum must fail to encode")
	}
}

func TestStepped(t *testing.T) {
	p := load(t, os.Getenv("KITCHEN_PLUGIN"))
	defer p.Close()
	inst, err := InstantiateDeferred(p)
	if err != nil {
		t.Fatal(err)
	}
	defer inst.Close()
	vm := morrow.NewVM()
	defer vm.Close()
	if err := StartRun(vm, inst, nil, Item{Class: "s"}, ShapeCircle{Value: 1.5}); err != nil {
		t.Fatal(err)
	}
	var names []string
	for {
		kind, value, _, err := vm.Resume(1000)
		if err != nil {
			t.Fatal(err)
		}
		if kind == morrow.StepDone {
			out, err := DecodeRunReturn(value)
			value.Close()
			if err != nil || out.IsErr || out.Ok.Outcome.Ok.Class != "s" {
				t.Fatalf("stepped %+v %v", out, err)
			}
			break
		}
		if kind != morrow.StepHostCall {
			continue
		}
		call, err := DecodePendingCall(vm)
		if err != nil {
			t.Fatal(err)
		}
		names = append(names, call.ExternName())
		switch c := call.(type) {
		case LogCall:
			err = c.Provide(vm, 0)
		case LookupCall:
			err = c.Provide(vm, MorrowOk[Item, string](Item{Class: c.Key}), 0)
		case NestedCall:
			err = c.Provide(vm, nil, 0)
		case PaintCall:
			err = c.Provide(vm, []Color{c.Color}, 0)
		case ScoresCall:
			err = c.Provide(vm, nil, 0)
		}
		if err != nil {
			t.Fatal(err)
		}
	}
	if len(names) != 5 {
		t.Fatalf("calls %v", names)
	}
}

func TestVerifyRejectsMismatch(t *testing.T) {
	dir := t.TempDir()
	bad := dir + "/bad.mr"
	_ = os.WriteFile(bad, []byte("import kitchen\npub const VERSION: Int = 1\npub fn run(input: kitchen.Item, shape: kitchen.Shape) -> Int { 1 }\n"), 0o644)
	p := load(t, bad)
	defer p.Close()
	err := Verify(p)
	if !errors.Is(err, morrow.ErrLink) {
		t.Fatalf("expected link error, got %v", err)
	}
	t.Log(err)
}
