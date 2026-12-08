--  Smoke test suite for the Morrow Ada 2012 binding.
--
--  Build and run from `ada/` after `cargo build -p morrow-ffi`:
--
--    gprbuild -P morrow.gpr && ./bin/smoke_test

with Ada.Command_Line;
with Ada.Exceptions;
with Ada.Strings.Fixed;
with Ada.Strings.Unbounded;
with Ada.Text_IO;
with Ada.Unchecked_Conversion;
with Interfaces;
with Interfaces.C;
with Morrow;

procedure Smoke_Test is

   use Ada.Strings.Unbounded;
   use Ada.Text_IO;
   use Interfaces;
   use Morrow;

   use type Interfaces.C.double;

   LF : constant Character := Character'Val (10);

   Passed : Natural := 0;
   Failed : Natural := 0;

   Test_Failure : exception;

   procedure Check (Cond : Boolean; Msg : String := "assertion failed") is
   begin
      if not Cond then
         raise Test_Failure with Msg;
      end if;
   end Check;

   function Contains (Haystack : String; Needle : String) return Boolean is
   begin
      return Ada.Strings.Fixed.Index (Haystack, Needle) > 0;
   end Contains;

   function Bits_To_Double is new Ada.Unchecked_Conversion
     (Source => Unsigned_64,
      Target => Interfaces.C.double);

   Host_Iface : constant String :=
     "pub extern fn lookup(key: String) -> Int" & LF &
     "pub extern fn log(msg: String) -> Unit" & LF &
     "pub extern fn fail(msg: String) -> Int" & LF;

   Plugin_Src : constant String :=
     "import host" & LF & LF &
     "pub fn sum(a: String, b: String) -> Int {" & LF &
     "    host.log(a)" & LF &
     "    host.lookup(a) + host.lookup(b)" & LF &
     "}" & LF & LF &
     "pub fn explode(msg: String) -> Int {" & LF &
     "    host.fail(msg)" & LF &
     "}" & LF & LF &
     "pub fn spin(n: Int) -> Int {" & LF &
     "    let mut i = 0" & LF &
     "    while i < n {" & LF &
     "        i += 1" & LF &
     "    }" & LF &
     "    i" & LF &
     "}" & LF & LF &
     "pub fn grow(n: Int) -> List<Int> {" & LF &
     "    let mut xs: List<Int> = []" & LF &
     "    for i in 0..n {" & LF &
     "        xs.push(i)" & LF &
     "    }" & LF &
     "    xs" & LF &
     "}" & LF;

   procedure Run_Test (Name : String; Test_Proc : not null access procedure) is
   begin
      Test_Proc.all;
      Passed := Passed + 1;
      Put_Line ("  PASS: " & Name);
   exception
      when E : others =>
         Failed := Failed + 1;
         Put_Line (Standard_Error, "  FAIL: " & Name & " -> " & Ada.Exceptions.Exception_Information (E));
   end Run_Test;

   procedure Test_Abi_Version is
   begin
      Check (Abi_Version = 1, "Abi_Version must equal 1");
      Check (Abi_Version = ABI_Version_Constant, "Abi_Version must match constant");
   end Test_Abi_Version;

   procedure Test_Compile_Diagnostics is
      Sources  : Source_Set;
      Got_Utf8 : Boolean := False;
   begin
      Add (Sources, "main", "pub fn main() -> Int {" & LF & "    false" & LF & "}" & LF);

      begin
         Add (Sources, "bad", (1 => Character'Val (16#FF#)));
      exception
         when Utf8_Error =>
            Got_Utf8 := True;
      end;
      Check (Got_Utf8, "invalid UTF-8 must raise Utf8_Error");

      declare
         Res : constant Compile_Result := Compile (Sources, "main");
         Json : constant String := To_String (Res.Diagnostics_Json);
      begin
         Check (not Res.Ok, "type error must fail compilation");
         Check (Contains (Json, """ok"":false"), "diagnostics must contain ok:false");
         Check (Contains (Json, """line"":2"), "diagnostics must point to line 2");
      end;
   end Test_Compile_Diagnostics;

   procedure Test_Bytecode_Roundtrip is
      Sources : Source_Set;
   begin
      Add (Sources, "main", "pub fn main() -> Int {" & LF & "    6 * 7" & LF & "}" & LF);
      declare
         Res : constant Compile_Result := Compile (Sources, "main");
      begin
         Check (Res.Ok, "compile must succeed");
         declare
            Image   : constant Byte_Array := Encode (Res.Prog);
            Got_Bad : Boolean := False;
         begin
            Check (Image'Length > 0, "encoded image must be non-empty");
            begin
               declare
                  Broken : Program := Load_Program (Image (Image'First .. Image'First + (Image'Length / 2) - 1));
                  pragma Unreferenced (Broken);
               begin
                  null;
               end;
            exception
               when Bad_Bytecode_Error =>
                  Got_Bad := True;
            end;
            Check (Got_Bad, "truncated bytecode must raise Bad_Bytecode_Error");

            declare
               Reloaded : constant Program := Load_Program (Image);
               Lnk      : Linker;
               Inst     : constant Instance := Instantiate (Lnk, Reloaded);
               Machine  : Vm;
               Started  : constant Start_Result := Start (Machine, Inst, "main");
               Step     : constant Step_Result := Resume (Machine);
               Got_Miss : Boolean := False;
            begin
               Check (Logical_Size (Reloaded) > 0, "logical size must be positive");
               Check (Started.Ok, "start must succeed");
               Check (Step.Kind = Step_Done, "expected Step_Done");
               Check (As_Int (View (Step.Val)) = 42, "expected 42");
               Check (Step.Stats.Fuel_Used > 0, "fuel used must be positive");

               begin
                  declare
                     Ign : constant Start_Result := Start (Machine, Inst, "missing");
                     pragma Unreferenced (Ign);
                  begin
                     null;
                  end;
               exception
                  when Not_Found_Error =>
                     Got_Miss := True;
               end;
               Check (Got_Miss, "missing export must raise Not_Found_Error");
            end;
         end;
      end;
   end Test_Bytecode_Roundtrip;

   procedure Test_Schema_And_Reachability is
      Sources : Source_Set;
   begin
      Add (Sources, "host", Host_Iface);
      Add (Sources, "plugin", Plugin_Src);
      declare
         Res : constant Compile_Result := Compile (Sources, "plugin");
      begin
         Check (Res.Ok, "compile must succeed");
         declare
            Sum_Reaches  : constant String := Export_Reaches_Json (Res.Prog, "sum");
            Spin_Reaches : constant String := Export_Reaches_Json (Res.Prog, "spin");
            Schema       : constant String := Schema_Json (Res.Prog);
            Got_Missing  : Boolean := False;
         begin
            Check (Sum_Reaches = "[""host.log"",""host.lookup""]", "unexpected reaches for sum");
            Check (Spin_Reaches = "[]", "unexpected reaches for spin");
            Check (Contains (Schema, """schema_version"":1"), "schema missing version");
            Check (Contains (Schema, """name"":""host.lookup"""), "schema missing host.lookup");

            begin
               declare
                  Ign : constant String := Export_Reaches_Json (Res.Prog, "missing");
                  pragma Unreferenced (Ign);
               begin
                  null;
               end;
            exception
               when Not_Found_Error =>
                  Got_Missing := True;
            end;
            Check (Got_Missing, "unknown export must raise Not_Found_Error");
         end;
      end;
   end Test_Schema_And_Reachability;

   procedure Test_Value_Roundtrip is
      Src : constant String :=
        "pub record Point {" & LF &
        "    x: Int," & LF &
        "    y: Float," & LF &
        "}" & LF & LF &
        "pub enum Shape {" & LF &
        "    Circle(Float)," & LF &
        "    Dot," & LF &
        "}" & LF & LF &
        "pub record All {" & LF &
        "    unit: Unit," & LF &
        "    flag: Bool," & LF &
        "    min_i: Int," & LF &
        "    max_i: Int," & LF &
        "    ratio: Float," & LF &
        "    name: String," & LF &
        "    tags: List<String>," & LF &
        "    ids: Map<Int, String>," & LF &
        "    names: Map<String, Int>," & LF &
        "    origin: Point," & LF &
        "    shape: Shape," & LF &
        "    some_v: Option<Int>," & LF &
        "    none_v: Option<Unit>," & LF &
        "    ok_v: Result<Int, String>," & LF &
        "    err_v: Result<Int, String>," & LF &
        "}" & LF & LF &
        "pub fn echo(a: All) -> All {" & LF &
        "    a" & LF &
        "}" & LF;

      Sources : Source_Set;
      Got_Inf : Boolean := False;
      Got_Nan : Boolean := False;
   begin
      begin
         declare
            Bad : Value := Make_Float (Bits_To_Double (16#7FF0_0000_0000_0000#));
            pragma Unreferenced (Bad);
         begin
            null;
         end;
      exception
         when Non_Finite_Error =>
            Got_Inf := True;
      end;
      Check (Got_Inf, "+Inf must raise Non_Finite_Error");

      begin
         declare
            Bad : Value := Make_Float (Bits_To_Double (16#7FF8_0000_0000_0000#));
            pragma Unreferenced (Bad);
         begin
            null;
         end;
      exception
         when Non_Finite_Error =>
            Got_Nan := True;
      end;
      Check (Got_Nan, "NaN must raise Non_Finite_Error");

      Add (Sources, "main", Src);
      declare
         Res : constant Compile_Result := Compile (Sources, "main");
      begin
         Check (Res.Ok, "value test compile must succeed");
         declare
            Lnk  : Linker;
            Inst : constant Instance := Instantiate (Lnk, Res.Prog);
            Vm_I : Vm;

            Tags  : Value := Make_List;
            T_A   : Value := Make_String ("a");
            T_B   : Value := Make_String ("b");
            Ids   : Value := Make_Map;
            S_7   : Value := Make_String ("seven");
            S_1   : Value := Make_String ("one");
            Names : Value := Make_Map;
            N_1   : Value := Make_Int (1);

            Pt_Fields     : Field_List;
            Pt_X          : Value := Make_Int (1);
            Pt_Y          : Value := Make_Float (0.5);
            Circle_Fields : Field_List;
            Circle_R      : Value := Make_Float (1.5);

            Some_Inner : Value := Make_Int (3);
            Ok_Inner   : Value := Make_Int (99);
            Err_Inner  : Value := Make_String ("oops");

            All_Fields : Field_List;
            F_Unit     : Value := Make_Unit;
            F_Bool     : Value := Make_Bool (True);
            F_Min      : Value := Make_Int (Integer_64'First);
            F_Max      : Value := Make_Int (Integer_64'Last);
            F_Float    : Value := Make_Float (2.5);
            F_Str      : Value := Make_String ("ada");
            F_None     : Value := Make_None;
            Got_Mixed  : Boolean := False;
         begin
            Push (Tags, T_A);
            Push (Tags, T_B);

            Insert_Int (Ids, 7, S_7);
            Insert_Int (Ids, 1, S_1);
            begin
               declare
                  U : Value := Make_Unit;
               begin
                  Insert_Str (Ids, "x", U);
               end;
            exception
               when Type_Error =>
                  Got_Mixed := True;
            end;
            Check (Got_Mixed, "mixed map keys must raise Type_Error");

            Insert_Str (Names, "x", N_1);

            Append (Pt_Fields, Pt_X);
            Append (Pt_Fields, Pt_Y);
            declare
               Pt_Val : Value := Make_Record ("Point", Pt_Fields);
            begin
               Append (Circle_Fields, Circle_R);
               declare
                  Shape_Val : Value := Make_Variant ("Shape", "Circle", Circle_Fields);
                  Some_Val  : Value := Make_Some (Some_Inner);
                  Ok_Val    : Value := Make_Ok (Ok_Inner);
                  Err_Val   : Value := Make_Err (Err_Inner);
               begin
                  Append (All_Fields, F_Unit);
                  Append (All_Fields, F_Bool);
                  Append (All_Fields, F_Min);
                  Append (All_Fields, F_Max);
                  Append (All_Fields, F_Float);
                  Append (All_Fields, F_Str);
                  Append (All_Fields, Tags);
                  Append (All_Fields, Ids);
                  Append (All_Fields, Names);
                  Append (All_Fields, Pt_Val);
                  Append (All_Fields, Shape_Val);
                  Append (All_Fields, Some_Val);
                  Append (All_Fields, F_None);
                  Append (All_Fields, Ok_Val);
                  Append (All_Fields, Err_Val);

                  declare
                     All_Val  : constant Value := Make_Record ("All", All_Fields);
                     Expected : constant String := Format_Canonical (View (All_Val));
                     Cloned   : constant Value := Clone (View (All_Val));
                     Started  : constant Start_Result := Start (Vm_I, Inst, "echo", (1 => View (All_Val)));
                     Step     : constant Step_Result := Resume (Vm_I);
                     R        : constant Value_Ref := View (Step.Val);
                     E0       : constant Map_Entry := Get_Map_Entry (Field_Get (R, 7), 0);
                     E1       : constant Map_Entry := Get_Map_Entry (Field_Get (R, 7), 1);
                     S0       : constant Map_Entry := Get_Map_Entry (Field_Get (R, 8), 0);
                  begin
                     Check (Format_Canonical (View (Cloned)) = Expected, "clone mismatch");
                     Check (Started.Ok, "echo start must succeed");
                     Check (Step.Kind = Step_Done, "echo must finish");
                     Check (Format_Canonical (R) = Expected, "roundtrip canonical mismatch");
                     Check (Kind (R) = Val_Record, "expected Val_Record");
                     Check (Type_Name (R) = "All", "expected All");
                     Check (Length (R) = 15, "expected 15 fields");
                     Check (Kind (Field_Get (R, 0)) = Val_Unit, "field 0 unit");
                     Check (As_Bool (Field_Get (R, 1)), "field 1 bool");
                     Check (As_Int (Field_Get (R, 2)) = Integer_64'First, "field 2 i64 min");
                     Check (As_Int (Field_Get (R, 3)) = Integer_64'Last, "field 3 i64 max");
                     Check (As_Float (Field_Get (R, 4)) = 2.5, "field 4 float");
                     Check (As_String (Field_Get (R, 5)) = "ada", "field 5 string");
                     Check (Length (Field_Get (R, 6)) = 2, "field 6 list len");
                     Check (As_String (List_Get (Field_Get (R, 6), 0)) = "a", "list[0]");
                     Check (As_String (List_Get (Field_Get (R, 6), 1)) = "b", "list[1]");
                     Check (not Is_Valid (List_Get (Field_Get (R, 6), 2)), "list[2] null");
                     Check (E0.Key_Kind = Key_Int and then E0.Int_Key = 1 and then As_String (E0.Val) = "one", "int map 0");
                     Check (E1.Key_Kind = Key_Int and then E1.Int_Key = 7 and then As_String (E1.Val) = "seven", "int map 1");
                     Check (S0.Key_Kind = Key_String and then To_String (S0.Str_Key) = "x" and then As_Int (S0.Val) = 1, "str map 0");
                     Check (Type_Name (Field_Get (R, 9)) = "Point", "nested Point");
                     Check (Variant_Name (Field_Get (R, 10)) = "Circle", "Shape::Circle");
                     Check (As_Float (Field_Get (Field_Get (R, 10), 0)) = 1.5, "Circle radius");
                     Check (Variant_Name (Field_Get (R, 11)) = "Some" and then As_Int (Field_Get (Field_Get (R, 11), 0)) = 3, "Option Some");
                     Check (Variant_Name (Field_Get (R, 12)) = "None", "Option None");
                     Check (Variant_Name (Field_Get (R, 13)) = "Ok" and then As_Int (Field_Get (Field_Get (R, 13), 0)) = 99, "Result Ok");
                     Check (Variant_Name (Field_Get (R, 14)) = "Err" and then As_String (Field_Get (Field_Get (R, 14), 0)) = "oops", "Result Err");
                  end;
               end;
            end;
         end;
      end;
   end Test_Value_Roundtrip;

   procedure Test_Deferred_Host_Calls_And_Stepping is
      Sources : Source_Set;
   begin
      Add (Sources, "host", Host_Iface);
      Add (Sources, "plugin", Plugin_Src);
      declare
         Res  : constant Compile_Result := Compile (Sources, "plugin");
         Lnk  : Linker;
         Vm_I : Vm;
      begin
         Check (Res.Ok, "compile must succeed");
         Defer_Extern (Lnk, "host.lookup");
         Defer_Extern (Lnk, "host.log");
         Defer_Extern (Lnk, "host.fail");

         declare
            Inst    : constant Instance := Instantiate (Lnk, Res.Prog);
            A_Val   : constant Value := Make_String ("a");
            B_Val   : constant Value := Make_String ("b");
            N_Val   : constant Value := Make_Int (250);
            Logs    : Natural := 0;
            Lookups : Natural := 0;
            Sum_Out : Integer_64 := 0;
            Slices  : Natural := 0;
            Full_F  : Unsigned_64 := 0;
            Full_M  : Unsigned_64 := 0;
         begin
            --  Full spin run baseline.
            declare
               S : constant Start_Result := Start (Vm_I, Inst, "spin", (1 => View (N_Val)), Default_Limits);
               R : constant Step_Result := Resume (Vm_I);
            begin
               Check (S.Ok and then R.Kind = Step_Done, "baseline spin must finish");
               Full_F := R.Stats.Fuel_Used;
               Full_M := R.Stats.Mem_Peak;
            end;

            --  Sliced spin run matches fuel and memory.
            declare
               S : constant Start_Result := Start (Vm_I, Inst, "spin", (1 => View (N_Val)), Default_Limits);
            begin
               Check (S.Ok, "sliced spin start");
               loop
                  Slices := Slices + 1;
                  declare
                     Step : constant Step_Result := Resume (Vm_I, 40);
                  begin
                     if Step.Kind = Step_Done then
                        Check (As_Int (View (Step.Val)) = 250, "sliced spin value");
                        Check (Step.Stats.Fuel_Used = Full_F, "sliced fuel mismatch");
                        Check (Step.Stats.Mem_Peak = Full_M, "sliced mem mismatch");
                        exit;
                     end if;
                     Check (Step.Kind = Step_Yielded, "expected yield");
                  end;
               end loop;
               Check (Slices > 5, "expected multiple slices");
            end;

            --  Deferred host calls.
            declare
               S : constant Start_Result := Start (Vm_I, Inst, "sum", (1 => View (A_Val), 2 => View (B_Val)));
            begin
               Check (S.Ok, "sum start");
               loop
                  declare
                     Step : constant Step_Result := Resume (Vm_I, 1000);
                  begin
                     case Step.Kind is
                        when Step_Yielded =>
                           null;
                        when Step_Host_Call =>
                           declare
                              Call : constant Pending_Call_Info := Pending_Call (Vm_I);
                              Name : constant String := To_String (Call.Name);
                           begin
                              if Name = "host.log" then
                                 Logs := Logs + 1;
                                 declare
                                    Reply : Value := Make_Unit;
                                 begin
                                    Check (Provide (Vm_I, Reply, 0) = Status_Ok, "provide unit");
                                 end;
                              else
                                 Check (Name = "host.lookup", "unexpected host call");
                                 Lookups := Lookups + 1;
                                 declare
                                    Key   : constant String := As_String (Call.Args (1));
                                    Reply : Value := Make_Int (if Key = "a" then 10 else 32);
                                 begin
                                    Check (Provide (Vm_I, Reply, 0) = Status_Ok, "provide int");
                                 end;
                              end if;
                           end;
                        when Step_Done =>
                           Sum_Out := As_Int (View (Step.Val));
                           exit;
                        when Step_Trap =>
                           Check (False, "unexpected trap in deferred sum");
                     end case;
                  end;
               end loop;
               Check (Logs = 1 and then Lookups = 2 and then Sum_Out = 42, "deferred sum failed");
            end;

            --  Provide_Error reports Trap_Host_Error on next Resume.
            declare
               S1 : constant Start_Result := Start (Vm_I, Inst, "sum", (1 => View (A_Val), 2 => View (B_Val)));
               R1 : constant Step_Result := Resume (Vm_I);
            begin
               Check (S1.Ok and then R1.Kind = Step_Host_Call, "expected host call");
               Check (Provide_Error (Vm_I, "log is full") = Status_Trap, "Provide_Error must return Status_Trap");
               declare
                  R2 : constant Step_Result := Resume (Vm_I, 1);
               begin
                  Check (R2.Kind = Step_Trap, "expected Step_Trap");
                  Check (R2.Trap.Kind = Trap_Host_Error, "expected Trap_Host_Error");
                  Check (To_String (R2.Trap.Message) = "log is full", "trap message mismatch");
               end;
            end;

            --  Cancel abandons active pending call.
            declare
               S2          : constant Start_Result := Start (Vm_I, Inst, "sum", (1 => View (A_Val), 2 => View (B_Val)));
               R3          : constant Step_Result := Resume (Vm_I);
               Got_Invalid : Boolean := False;
            begin
               Check (S2.Ok and then R3.Kind = Step_Host_Call, "expected host call before cancel");
               Cancel (Vm_I);
               begin
                  declare
                     Ign : constant Pending_Call_Info := Pending_Call (Vm_I);
                     pragma Unreferenced (Ign);
                  begin
                     null;
                  end;
               exception
                  when Invalid_Arg_Error =>
                     Got_Invalid := True;
               end;
               Check (Got_Invalid, "Pending_Call after cancel must raise Invalid_Arg_Error");
            end;
         end;
      end;
   end Test_Deferred_Host_Calls_And_Stepping;

   procedure Test_Limits_And_Traps is
      Sources : Source_Set;
   begin
      Add (Sources, "host", Host_Iface);
      Add (Sources, "plugin", Plugin_Src);
      declare
         Res  : constant Compile_Result := Compile (Sources, "plugin");
         Lnk  : Linker;
         Vm_I : Vm;
      begin
         Check (Res.Ok, "compile must succeed");
         Defer_Extern (Lnk, "host.lookup");
         Defer_Extern (Lnk, "host.log");
         Defer_Extern (Lnk, "host.fail");

         declare
            Inst       : constant Instance := Instantiate (Lnk, Res.Prog);
            N_Val      : constant Value := Make_Int (300);
            Exact_Fuel : Unsigned_64 := 0;
            Peak_Mem   : Unsigned_64 := 0;
         begin
            declare
               S : constant Start_Result := Start (Vm_I, Inst, "spin", (1 => View (N_Val)), Default_Limits);
               R : constant Step_Result := Resume (Vm_I);
            begin
               Check (S.Ok and then R.Kind = Step_Done, "spin must finish");
               Exact_Fuel := R.Stats.Fuel_Used;
            end;

            declare
               Tight : constant Limits :=
                 (Fuel         => Exact_Fuel - 1,
                  Memory_Bytes => Default_Limits.Memory_Bytes,
                  Call_Depth   => Default_Limits.Call_Depth);
               S : constant Start_Result := Start (Vm_I, Inst, "spin", (1 => View (N_Val)), Tight);
               R : constant Step_Result := Resume (Vm_I);
            begin
               Check (S.Ok and then R.Kind = Step_Trap, "expected OutOfFuel trap");
               Check (R.Trap.Kind = Trap_Out_Of_Fuel, "expected Trap_Out_Of_Fuel");
               Check (R.Trap.Stats.Fuel_Used = Exact_Fuel - 1, "fuelUsed mismatch on trap");
               Check (Contains (To_String (R.Trap.Json), """trap"":""OutOfFuel"""), "trap json mismatch");
            end;

            declare
               S : constant Start_Result := Start (Vm_I, Inst, "grow", (1 => View (N_Val)), Default_Limits);
               R : constant Step_Result := Resume (Vm_I);
            begin
               Check (S.Ok and then R.Kind = Step_Done, "grow must finish");
               Check (Length (View (R.Val)) = 300, "grow length must be 300");
               Peak_Mem := R.Stats.Mem_Peak;
            end;

            declare
               Tight : constant Limits :=
                 (Fuel         => Default_Limits.Fuel,
                  Memory_Bytes => Peak_Mem - 1,
                  Call_Depth   => Default_Limits.Call_Depth);
               S : constant Start_Result := Start (Vm_I, Inst, "grow", (1 => View (N_Val)), Tight);
               R : constant Step_Result := Resume (Vm_I);
            begin
               Check (S.Ok and then R.Kind = Step_Trap, "expected OutOfMemory trap");
               Check (R.Trap.Kind = Trap_Out_Of_Memory, "expected Trap_Out_Of_Memory");
            end;
         end;
      end;
   end Test_Limits_And_Traps;

   procedure Test_Flight_Recorder is
      Sources : Source_Set;
   begin
      Add (Sources, "host", Host_Iface);
      Add (Sources, "plugin", Plugin_Src);
      declare
         Res  : constant Compile_Result := Compile (Sources, "plugin");
         Lnk  : Linker;
         Vm_I : Vm;
      begin
         Check (Res.Ok, "compile must succeed");
         Defer_Extern (Lnk, "host.lookup");
         Defer_Extern (Lnk, "host.log");
         Defer_Extern (Lnk, "host.fail");

         declare
            Inst      : constant Instance := Instantiate (Lnk, Res.Prog);
            A_Val     : constant Value := Make_String ("a");
            B_Val     : constant Value := Make_String ("b");
            Got_Empty : Boolean := False;
         begin
            begin
               declare
                  Ign : constant String := Take_Transcript_Json (Vm_I);
                  pragma Unreferenced (Ign);
               begin
                  null;
               end;
            exception
               when Not_Found_Error =>
                  Got_Empty := True;
            end;
            Check (Got_Empty, "Take_Transcript_Json before recording must raise Not_Found_Error");

            Set_Recording (Vm_I, True);
            declare
               S : constant Start_Result := Start (Vm_I, Inst, "sum", (1 => View (A_Val), 2 => View (B_Val)));
            begin
               Check (S.Ok, "recorded sum start");
               loop
                  declare
                     Step : constant Step_Result := Resume (Vm_I);
                  begin
                     if Step.Kind = Step_Done then
                        Check (As_Int (View (Step.Val)) = 42, "recorded sum must equal 42");
                        exit;
                     elsif Step.Kind = Step_Host_Call then
                        declare
                           Call : constant Pending_Call_Info := Pending_Call (Vm_I);
                           Name : constant String := To_String (Call.Name);
                        begin
                           if Name = "host.log" then
                              declare
                                 Reply : Value := Make_Unit;
                              begin
                                 Check (Provide (Vm_I, Reply, 0) = Status_Ok, "provide unit");
                              end;
                           else
                              declare
                                 Key   : constant String := As_String (Call.Args (1));
                                 Reply : Value := Make_Int (if Key = "a" then 10 else 32);
                              begin
                                 Check (Provide (Vm_I, Reply, 0) = Status_Ok, "provide int");
                              end;
                           end if;
                        end;
                     else
                        Check (Step.Kind = Step_Yielded, "unexpected trap in recorded run");
                     end if;
                  end;
               end loop;
            end;

            declare
               Transcript : constant String := Take_Transcript_Json (Vm_I);
               Report     : constant Replay_Result := Replay_Json (Res.Prog, Transcript);
               Bad_Replay : constant Replay_Result := Replay_Json (Res.Prog, "not json");
               Got_Second : Boolean := False;
            begin
               Check (Contains (Transcript, """export"":""sum"""), "transcript missing export sum");
               Check (Report.Ok, "replay must succeed");
               Check (Contains (To_String (Report.Report_Json), """ok"":true"), "replay report missing ok:true");
               Check (not Bad_Replay.Ok and then Bad_Replay.Status = Status_Invalid_Arg, "bad replay status");
               Check (Length (Bad_Replay.Error_Message) > 0, "bad replay must carry last_error");

               begin
                  declare
                     Ign : constant String := Take_Transcript_Json (Vm_I);
                     pragma Unreferenced (Ign);
                  begin
                     null;
                  end;
               exception
                  when Not_Found_Error =>
                     Got_Second := True;
               end;
               Check (Got_Second, "second Take_Transcript_Json must raise Not_Found_Error");
            end;
         end;
      end;
   end Test_Flight_Recorder;

begin
   Put_Line ("Running Morrow Ada 2012 binding smoke tests...");
   Run_Test ("abi version", Test_Abi_Version'Access);
   Run_Test ("source set and compile diagnostics json", Test_Compile_Diagnostics'Access);
   Run_Test ("bytecode encode and decode roundtrip", Test_Bytecode_Roundtrip'Access);
   Run_Test ("schema and static reachability", Test_Schema_And_Reachability'Access);
   Run_Test ("value roundtrip across all types and i64 bounds", Test_Value_Roundtrip'Access);
   Run_Test ("deferred host calls, stepped execution, provide_error, cancel", Test_Deferred_Host_Calls_And_Stepping'Access);
   Run_Test ("limits and traps (OutOfFuel, OutOfMemory, stats)", Test_Limits_And_Traps'Access);
   Run_Test ("flight recorder set_recording, take_transcript_json, replay_json", Test_Flight_Recorder'Access);

   Put_Line ("Ada smoke tests:" & Natural'Image (Passed) & " passed," & Natural'Image (Failed) & " failed");
   if Failed /= 0 then
      Ada.Command_Line.Set_Exit_Status (Ada.Command_Line.Failure);
   end if;
end Smoke_Test;
