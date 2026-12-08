# Morrow for Ada 2012

`ada/src/` wraps the Morrow C99 ABI (`c/include/morrow.h`, ABI version 1) in zero-dependency Ada 2012 packages.

- `Morrow_C` (`src/morrow_c.ads`) declares the raw `Interfaces.C` enums, structs, opaque handles, and `Convention => C` imports.
- `Morrow` (`src/morrow.ads`, `src/morrow.adb`) wraps every owned C handle (`Source_Set`, `Program`, `Linker`, `Instance`, `Vm`, `Value`, `Field_List`) in `Ada.Finalization.Limited_Controlled` so handles free automatically on scope exit.
- `Value_Ref` is a borrowed, read-only view valid while its owner lives.
- Host calls use deferred execution (`Defer_Extern`, `Start`, `Resume`, `Pending_Call`, `Provide`, `Provide_Error`, `Cancel`) with zero C callback pointers.

## Build and run the tests

Build the Rust FFI library first, then build and run the smoke tests with GNAT and GPRbuild:

```sh
cargo build -p morrow-ffi
cd ada
gprbuild -P morrow.gpr
./bin/smoke_test
```

To link a different build (such as release or a shared library), pass `MORROW_LIB`:

```sh
gprbuild -P morrow.gpr -XMORROW_LIB=../target/release/libmorrow_ffi.a
```

You can also compile without `gprbuild` using `gnatmake`:

```sh
gnatmake -gnat2012 -Isrc tests/smoke_test.adb -o smoke_test \
  -largs ../target/debug/libmorrow_ffi.a -lpthread -ldl -lm
./smoke_test
```

On macOS, drop `-lpthread -ldl -lm`.

## Example

```ada
with Ada.Strings.Unbounded;
with Ada.Text_IO;
with Interfaces;
with Morrow;

procedure Main is
   use Ada.Strings.Unbounded;
   use Morrow;

   Sources : Source_Set;
   Lnk     : Linker;
   Machine : Vm;
begin
   Add (Sources, "host", "pub extern fn lookup(key: String) -> Int" & Character'Val (10));
   Add (Sources, "main", "import host" & Character'Val (10) &
        "pub fn f() -> Int { host.lookup(""a"") + 1 }" & Character'Val (10));

   declare
      Compiled : constant Compile_Result := Compile (Sources, "main");
   begin
      if not Compiled.Ok then
         Ada.Text_IO.Put_Line (To_String (Compiled.Diagnostics_Json));
         return;
      end if;

      Defer_Extern (Lnk, "host.lookup");
      declare
         Inst    : constant Instance := Instantiate (Lnk, Compiled.Prog);
         Started : constant Start_Result := Start (Machine, Inst, "f", No_Args, Default_Limits);
      begin
         if not Started.Ok then
            Ada.Text_IO.Put_Line (To_String (Started.Trap.Json));
            return;
         end if;

         loop
            declare
               Step : constant Step_Result := Resume (Machine, 1_000);
            begin
               case Step.Kind is
                  when Step_Yielded =>
                     null;
                  when Step_Host_Call =>
                     declare
                        Reply : Value := Make_Int (41);
                     begin
                        if Provide (Machine, Reply, 0) = Status_Trap then
                           null; -- next Resume reports the trap
                        end if;
                     end;
                  when Step_Done =>
                     Ada.Text_IO.Put_Line (Interfaces.Integer_64'Image (As_Int (View (Step.Val))));
                     exit;
                  when Step_Trap =>
                     Ada.Text_IO.Put_Line (To_String (Step.Trap.Json));
                     exit;
               end case;
            end;
         end loop;
      end;
   end;
end Main;
```

## Schema, reachability, and flight recording

- `Schema_Json (Prog)` returns the JSON capability manifest with exports, externs, types, and the bytecode SHA-256.
- `Export_Reaches_Json (Prog, "f")` returns a sorted JSON array of externs reachable from export `"f"`.
- `Set_Recording (Machine, True)` records subsequent runs. Call `Take_Transcript_Json (Machine)` after a run finishes, then verify it offline with `Replay_Json (Prog, Transcript)`.

## Ownership rules

- `Push`, `Insert_Int`, `Insert_Str`, `Append`, `Make_Record`, `Make_Variant`, `Make_Some`, `Make_Ok`, `Make_Err`, and `Provide` take ownership of the passed `Value` handles, even if the call raises an exception.
- `Value_Ref` borrows from its owning `Value` or pending VM call. Call `Clone (Ref)` to keep an owned copy.
- Handles are not thread-safe. Create one `Vm` per task.
