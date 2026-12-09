--  Idiomatic Ada 2012 RAII wrapper over the Morrow C99 ABI (`c/include/morrow.h`).
--
--  - Owning handles (`Source_Set`, `Program`, `Linker`, `Instance`, `Vm`,
--    `Value`, `Field_List`) extend `Ada.Finalization.Limited_Controlled` and
--    free their C handle automatically on scope exit.
--  - `Value_Ref` is a borrowed read-only view valid while its owner lives.
--  - Host calls use deferred execution (`Defer_Extern`, `Start`, `Resume`,
--    `Pending_Call`, `Provide`, `Provide_Error`, `Cancel`) with zero C
--    callback function pointers.

with Ada.Containers.Vectors;
with Ada.Finalization;
with Ada.Strings.Unbounded;
with Interfaces;
with Interfaces.C;
with Morrow_C;

package Morrow is

   ABI_Version_Constant : constant Interfaces.Unsigned_32 := Morrow_C.MORROW_ABI_VERSION;

   function Abi_Version return Interfaces.Unsigned_32;

   --  Exceptions for non-trap API failures.
   Invalid_Arg_Error  : exception;
   Link_Error         : exception;
   Type_Error         : exception;
   Not_Found_Error    : exception;
   Reentrant_Error    : exception;
   Bad_Bytecode_Error : exception;
   Utf8_Error         : exception;
   Non_Finite_Error   : exception;
   Bad_State_Error    : exception;
   Checkpoint_Error   : exception;
   Internal_Error     : exception;

   type Status_Code is
     (Status_Ok,
      Status_Invalid_Arg,
      Status_Compile,
      Status_Link,
      Status_Trap,
      Status_Type,
      Status_Not_Found,
      Status_Reentrant,
      Status_Bad_Bytecode,
      Status_Utf8,
      Status_Non_Finite,
      Status_Bad_State,
      Status_Checkpoint,
      Status_Internal);

   type Trap_Kind is
     (Trap_None,
      Trap_Out_Of_Fuel,
      Trap_Out_Of_Memory,
      Trap_Call_Depth_Exceeded,
      Trap_Integer_Overflow,
      Trap_Division_By_Zero,
      Trap_Float_Not_Finite,
      Trap_Index_Out_Of_Bounds,
      Trap_Key_Not_Found,
      Trap_Host_Error,
      Trap_Host_Type_Mismatch,
      Trap_Bad_Bytecode,
      Trap_Assertion_Failed);

   type Step_Kind is
     (Step_Done,
      Step_Yielded,
      Step_Host_Call,
      Step_Trap);

   type Value_Kind is
     (Val_Unit,
      Val_Bool,
      Val_Int,
      Val_Float,
      Val_String,
      Val_List,
      Val_Map,
      Val_Record,
      Val_Variant);

   type Byte_Array is array (Positive range <>) of aliased Interfaces.Unsigned_8;

   type Limits is record
      Fuel         : Interfaces.Unsigned_64 := 100_000;
      Memory_Bytes : Interfaces.Unsigned_64 := 1_048_576;
      Call_Depth   : Interfaces.Unsigned_32 := 64;
   end record;

   Default_Limits : constant Limits :=
     (Fuel         => 100_000,
      Memory_Bytes => 1_048_576,
      Call_Depth   => 64);

   type Run_Stats is record
      Fuel_Used : Interfaces.Unsigned_64 := 0;
      Mem_Peak  : Interfaces.Unsigned_64 := 0;
   end record;

   type Trap_Info is record
      Kind    : Trap_Kind := Trap_None;
      Message : Ada.Strings.Unbounded.Unbounded_String;
      Json    : Ada.Strings.Unbounded.Unbounded_String;
      Stats   : Run_Stats;
   end record;

   --  -----------------------------------------------------------------------
   --  Values
   --  -----------------------------------------------------------------------

   type Value_Ref is private;
   Null_Value_Ref : constant Value_Ref;

   type Value_Ref_Array is array (Positive range <>) of Value_Ref;
   No_Args : constant Value_Ref_Array (1 .. 0);

   type Value is limited private;

   --  Accumulator for owned fields passed to `Make_Record` or `Make_Variant`.
   type Field_List is limited private;

   type Map_Key_Kind is (Key_Int, Key_String);

   type Map_Entry is record
      Key_Kind : Map_Key_Kind := Key_Int;
      Int_Key  : Interfaces.Integer_64 := 0;
      Str_Key  : Ada.Strings.Unbounded.Unbounded_String;
      Val      : Value_Ref;
   end record;

   --  Value constructors
   function Make_Unit return Value;
   function Make_Bool (V : Boolean) return Value;
   function Make_Int (V : Interfaces.Integer_64) return Value;
   function Make_Float (V : Interfaces.C.double) return Value;
   function Make_String (S : String) return Value;
   function Make_List return Value;
   function Make_Map return Value;

   --  Transfers ownership of `Elem` into `List` (even on error).
   procedure Push (List : in out Value; Elem : in out Value);

   --  Transfers ownership of `Val` into `Map` (even on error).
   procedure Insert_Int
     (Map : in out Value;
      Key : Interfaces.Integer_64;
      Val : in out Value);

   procedure Insert_Str
     (Map : in out Value;
      Key : String;
      Val : in out Value);

   --  Transfers ownership of `Field` into `Fields`.
   procedure Append (Fields : in out Field_List; Field : in out Value);

   --  Consumes all handles in `Fields` (even on error).
   function Make_Record (Type_Name : String; Fields : in out Field_List) return Value;
   function Make_Variant (Type_Name : String; Variant_Name : String) return Value;
   function Make_Variant
     (Type_Name    : String;
      Variant_Name : String;
      Fields       : in out Field_List) return Value;

   function Make_Some (Inner : in out Value) return Value;
   function Make_None return Value;
   function Make_Ok (Inner : in out Value) return Value;
   function Make_Err (Inner : in out Value) return Value;

   --  Value inspection
   function View (V : Value) return Value_Ref;
   function Is_Valid (V : Value) return Boolean;
   function Is_Valid (V : Value_Ref) return Boolean;

   function Kind (V : Value_Ref) return Value_Kind;
   function As_Bool (V : Value_Ref) return Boolean;
   function As_Int (V : Value_Ref) return Interfaces.Integer_64;
   function As_Float (V : Value_Ref) return Interfaces.C.double;
   function As_String (V : Value_Ref) return String;
   function Length (V : Value_Ref) return Natural;
   function List_Get (V : Value_Ref; Index : Natural) return Value_Ref;
   function Field_Get (V : Value_Ref; Index : Natural) return Value_Ref;
   function Get_Map_Entry (V : Value_Ref; Index : Natural) return Map_Entry;
   function Type_Name (V : Value_Ref) return String;
   function Variant_Name (V : Value_Ref) return String;
   function Format_Canonical (V : Value_Ref) return String;
   function Clone (V : Value_Ref) return Value;

   --  -----------------------------------------------------------------------
   --  Source_Set & Program
   --  -----------------------------------------------------------------------

   type Program is limited private;

   type Compile_Result is limited record
      Ok               : Boolean := False;
      Prog             : Program;
      Diagnostics_Json : Ada.Strings.Unbounded.Unbounded_String;
   end record;

   type Replay_Result is record
      Ok            : Boolean := False;
      Status        : Status_Code := Status_Ok;
      Report_Json   : Ada.Strings.Unbounded.Unbounded_String;
      Error_Message : Ada.Strings.Unbounded.Unbounded_String;
   end record;

   type Source_Set is limited private;

   procedure Add (Sources : in out Source_Set; Name : String; Text : String);
   function Compile (Sources : Source_Set; Root_Module : String) return Compile_Result;

   function Load_Program (Image : Byte_Array) return Program;
   function Encode (Prog : Program) return Byte_Array;
   function Logical_Size (Prog : Program) return Interfaces.Unsigned_64;
   function Schema_Json (Prog : Program) return String;
   function Export_Reaches_Json (Prog : Program; Export_Name : String) return String;
   function Replay_Json (Prog : Program; Transcript_Json : String) return Replay_Result;

   --  -----------------------------------------------------------------------
   --  Linker, Instance & Vm
   --  -----------------------------------------------------------------------

   type Instance is limited private;
   type Linker is limited private;

   procedure Defer_Extern (Self : in out Linker; Qualified_Name : String);
   function Instantiate (Self : Linker; Prog : Program) return Instance;

   type Start_Result is record
      Ok   : Boolean := True;
      Trap : Trap_Info;
   end record;

   type Step_Result is limited record
      Kind  : Step_Kind := Step_Yielded;
      Val   : Value;
      Stats : Run_Stats;
      Trap  : Trap_Info;
   end record;

   type Pending_Call_Info (Arg_Count : Natural) is record
      Name : Ada.Strings.Unbounded.Unbounded_String;
      Args : Value_Ref_Array (1 .. Arg_Count);
   end record;

   type Vm is limited private;

   procedure Set_Recording (Self : in out Vm; Enabled : Boolean);
   function Take_Transcript_Json (Self : in out Vm) return String;

   function Start
     (Self        : in out Vm;
      Inst        : Instance;
      Export_Name : String;
      Args        : Value_Ref_Array := No_Args) return Start_Result;

   function Start
     (Self        : in out Vm;
      Inst        : Instance;
      Export_Name : String;
      Args        : Value_Ref_Array;
      Budget      : Limits) return Start_Result;

   function Resume
     (Self       : in out Vm;
      Slice_Fuel : Interfaces.Unsigned_64 := Interfaces.Unsigned_64'Last) return Step_Result;

   function Pending_Call (Self : Vm) return Pending_Call_Info;

   --  Consumes `Reply` even on failure. Returns `Status_Ok` or `Status_Trap`.
   function Provide
     (Self      : in out Vm;
      Reply     : in out Value;
      Host_Fuel : Interfaces.Unsigned_64 := 0) return Status_Code;

   --  Fails the pending host call with `Trap_Host_Error` reported on next `Resume`.
   function Provide_Error
     (Self    : in out Vm;
      Message : String) return Status_Code;

   procedure Cancel (Self : in out Vm);

private

   use type Morrow_C.Value_Ptr;

   package Value_Ptr_Vectors is new Ada.Containers.Vectors
     (Index_Type   => Positive,
      Element_Type => Morrow_C.Value_Ptr);

   type Value_Ref is record
      Handle : Morrow_C.Value_Ptr := Morrow_C.Null_Value;
   end record;

   Null_Value_Ref : constant Value_Ref := (Handle => Morrow_C.Null_Value);
   No_Args        : constant Value_Ref_Array (1 .. 0) := (others => Null_Value_Ref);

   type Value_Ctrl is new Ada.Finalization.Limited_Controlled with record
      Handle : Morrow_C.Value_Ptr := Morrow_C.Null_Value;
   end record;

   overriding procedure Finalize (Self : in out Value_Ctrl);

   type Value is limited record
      Ctrl : Value_Ctrl;
   end record;

   type Field_List_Ctrl is new Ada.Finalization.Limited_Controlled with record
      Items : Value_Ptr_Vectors.Vector;
   end record;

   overriding procedure Finalize (Self : in out Field_List_Ctrl);

   type Field_List is limited record
      Ctrl : Field_List_Ctrl;
   end record;

   type Program_Ctrl is new Ada.Finalization.Limited_Controlled with record
      Handle : Morrow_C.Program_Ptr := Morrow_C.Null_Program;
   end record;

   overriding procedure Finalize (Self : in out Program_Ctrl);

   type Program is limited record
      Ctrl : Program_Ctrl;
   end record;

   type Source_Set_Ctrl is new Ada.Finalization.Limited_Controlled with record
      Handle : Morrow_C.Sources_Ptr := Morrow_C.Null_Sources;
   end record;

   overriding procedure Initialize (Self : in out Source_Set_Ctrl);
   overriding procedure Finalize (Self : in out Source_Set_Ctrl);

   type Source_Set is limited record
      Ctrl : Source_Set_Ctrl;
   end record;

   type Instance_Ctrl is new Ada.Finalization.Limited_Controlled with record
      Handle : Morrow_C.Instance_Ptr := Morrow_C.Null_Instance;
   end record;

   overriding procedure Finalize (Self : in out Instance_Ctrl);

   type Instance is limited record
      Ctrl : Instance_Ctrl;
   end record;

   type Linker_Ctrl is new Ada.Finalization.Limited_Controlled with record
      Handle : Morrow_C.Linker_Ptr := Morrow_C.Null_Linker;
   end record;

   overriding procedure Initialize (Self : in out Linker_Ctrl);
   overriding procedure Finalize (Self : in out Linker_Ctrl);

   type Linker is limited record
      Ctrl : Linker_Ctrl;
   end record;

   type Vm_Ctrl is new Ada.Finalization.Limited_Controlled with record
      Handle : Morrow_C.Vm_Ptr := Morrow_C.Null_Vm;
   end record;

   overriding procedure Initialize (Self : in out Vm_Ctrl);
   overriding procedure Finalize (Self : in out Vm_Ctrl);

   type Vm is limited record
      Ctrl : Vm_Ctrl;
   end record;

end Morrow;
