--  Low-level Ada 2012 Interfaces.C bindings for the Morrow v0.2 C99 ABI
--  (`c/include/morrow.h`, ABI version 1).

with Interfaces;
with Interfaces.C;
with System;

package Morrow_C is

   MORROW_ABI_VERSION : constant Interfaces.Unsigned_32 := 1;

   --  C99 _Bool (1-byte unsigned value, 0 = false, 1 = true).
   type C_Bool is new Interfaces.C.unsigned_char;
   C_False : constant C_Bool := 0;
   C_True  : constant C_Bool := 1;

   --  Status codes (`enum morrow_status`).
   type Morrow_Status is new Interfaces.C.int;
   MORROW_OK               : constant Morrow_Status := 0;
   MORROW_ERR_INVALID_ARG  : constant Morrow_Status := 1;
   MORROW_ERR_COMPILE      : constant Morrow_Status := 2;
   MORROW_ERR_LINK         : constant Morrow_Status := 3;
   MORROW_ERR_TRAP         : constant Morrow_Status := 4;
   MORROW_ERR_TYPE         : constant Morrow_Status := 5;
   MORROW_ERR_NOT_FOUND    : constant Morrow_Status := 6;
   MORROW_ERR_REENTRANT    : constant Morrow_Status := 7;
   MORROW_ERR_BAD_BYTECODE : constant Morrow_Status := 8;
   MORROW_ERR_UTF8         : constant Morrow_Status := 9;
   MORROW_ERR_NON_FINITE   : constant Morrow_Status := 10;
   MORROW_ERR_BAD_STATE    : constant Morrow_Status := 11;
   MORROW_ERR_CHECKPOINT   : constant Morrow_Status := 12;
   MORROW_ERR_INTERNAL     : constant Morrow_Status := 255;

   --  Trap categories (`enum morrow_trap_kind`).
   type Morrow_Trap_Kind is new Interfaces.C.int;
   MORROW_TRAP_NONE                : constant Morrow_Trap_Kind := 0;
   MORROW_TRAP_OUT_OF_FUEL         : constant Morrow_Trap_Kind := 1;
   MORROW_TRAP_OUT_OF_MEMORY       : constant Morrow_Trap_Kind := 2;
   MORROW_TRAP_CALL_DEPTH_EXCEEDED : constant Morrow_Trap_Kind := 3;
   MORROW_TRAP_INTEGER_OVERFLOW    : constant Morrow_Trap_Kind := 4;
   MORROW_TRAP_DIVISION_BY_ZERO    : constant Morrow_Trap_Kind := 5;
   MORROW_TRAP_FLOAT_NOT_FINITE    : constant Morrow_Trap_Kind := 6;
   MORROW_TRAP_INDEX_OUT_OF_BOUNDS : constant Morrow_Trap_Kind := 7;
   MORROW_TRAP_KEY_NOT_FOUND       : constant Morrow_Trap_Kind := 8;
   MORROW_TRAP_HOST_ERROR          : constant Morrow_Trap_Kind := 9;
   MORROW_TRAP_HOST_TYPE_MISMATCH  : constant Morrow_Trap_Kind := 10;
   MORROW_TRAP_BAD_BYTECODE        : constant Morrow_Trap_Kind := 11;
   MORROW_TRAP_ASSERTION_FAILED    : constant Morrow_Trap_Kind := 12;

   --  Stepped resume outcomes (`enum morrow_step_kind`).
   type Morrow_Step_Kind is new Interfaces.C.int;
   MORROW_STEP_DONE      : constant Morrow_Step_Kind := 0;
   MORROW_STEP_YIELDED   : constant Morrow_Step_Kind := 1;
   MORROW_STEP_HOST_CALL : constant Morrow_Step_Kind := 2;

   --  Value shapes (`enum morrow_value_kind`).
   type Morrow_Value_Kind is new Interfaces.C.int;
   MORROW_VAL_UNIT    : constant Morrow_Value_Kind := 0;
   MORROW_VAL_BOOL    : constant Morrow_Value_Kind := 1;
   MORROW_VAL_INT     : constant Morrow_Value_Kind := 2;
   MORROW_VAL_FLOAT   : constant Morrow_Value_Kind := 3;
   MORROW_VAL_STRING  : constant Morrow_Value_Kind := 4;
   MORROW_VAL_LIST    : constant Morrow_Value_Kind := 5;
   MORROW_VAL_MAP     : constant Morrow_Value_Kind := 6;
   MORROW_VAL_RECORD  : constant Morrow_Value_Kind := 7;
   MORROW_VAL_VARIANT : constant Morrow_Value_Kind := 8;

   --  Plain C structs (`morrow_str`, `morrow_bytes`, `morrow_limits`, `morrow_stats`).
   --  `C_Pass_By_Copy` matches C's pass/return-by-value ABI on x86_64/ARM64.
   type Morrow_Str is record
      Ptr : System.Address := System.Null_Address;
      Len : Interfaces.C.size_t := 0;
   end record
     with Convention => C_Pass_By_Copy;

   type Morrow_Bytes is record
      Ptr : System.Address := System.Null_Address;
      Len : Interfaces.C.size_t := 0;
   end record
     with Convention => C_Pass_By_Copy;

   type Morrow_Limits is record
      Fuel         : Interfaces.Unsigned_64 := 100_000;
      Memory_Bytes : Interfaces.Unsigned_64 := 1_048_576;
      Call_Depth   : Interfaces.Unsigned_32 := 64;
   end record
     with Convention => C_Pass_By_Copy;

   type Morrow_Stats is record
      Fuel_Used : Interfaces.Unsigned_64 := 0;
      Mem_Peak  : Interfaces.Unsigned_64 := 0;
   end record
     with Convention => C_Pass_By_Copy;

   --  Opaque handle pointers.
   type Sources_Ptr is new System.Address;
   type Program_Ptr is new System.Address;
   type Diagnostics_Ptr is new System.Address;
   type Linker_Ptr is new System.Address;
   type Instance_Ptr is new System.Address;
   type Vm_Ptr is new System.Address;
   type Value_Ptr is new System.Address;
   type Trap_Ptr is new System.Address;
   type Call_Ptr is new System.Address;
   type Buffer_Ptr is new System.Address;

   Null_Sources     : constant Sources_Ptr := Sources_Ptr (System.Null_Address);
   Null_Program     : constant Program_Ptr := Program_Ptr (System.Null_Address);
   Null_Diagnostics : constant Diagnostics_Ptr := Diagnostics_Ptr (System.Null_Address);
   Null_Linker      : constant Linker_Ptr := Linker_Ptr (System.Null_Address);
   Null_Instance    : constant Instance_Ptr := Instance_Ptr (System.Null_Address);
   Null_Vm          : constant Vm_Ptr := Vm_Ptr (System.Null_Address);
   Null_Value       : constant Value_Ptr := Value_Ptr (System.Null_Address);
   Null_Trap        : constant Trap_Ptr := Trap_Ptr (System.Null_Address);
   Null_Call        : constant Call_Ptr := Call_Ptr (System.Null_Address);
   Null_Buffer      : constant Buffer_Ptr := Buffer_Ptr (System.Null_Address);

   --  ABI version
   function Abi_Version return Interfaces.Unsigned_32
     with Import => True, Convention => C, External_Name => "morrow_abi_version";

   --  Owned byte buffer
   function Buffer_Bytes (Buf : Buffer_Ptr) return Morrow_Bytes
     with Import => True, Convention => C, External_Name => "morrow_buffer_bytes";

   procedure Buffer_Free (Buf : Buffer_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_buffer_free";

   --  Source set & compilation
   function Sources_New return Sources_Ptr
     with Import => True, Convention => C, External_Name => "morrow_sources_new";

   function Sources_Add
     (Sources : Sources_Ptr;
      Name    : Morrow_Str;
      Text    : Morrow_Str) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_sources_add";

   procedure Sources_Free (Sources : Sources_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_sources_free";

   function Compile
     (Sources     : Sources_Ptr;
      Root_Module : Morrow_Str;
      Out_Program : access Program_Ptr;
      Out_Diags   : access Diagnostics_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_compile";

   function Program_Load
     (Bytes       : System.Address;
      Len         : Interfaces.C.size_t;
      Out_Program : access Program_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_program_load";

   function Program_Encode
     (Program : Program_Ptr;
      Out_Buf : access Buffer_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_program_encode";

   function Program_Logical_Size (Program : Program_Ptr) return Interfaces.Unsigned_64
     with Import => True, Convention => C, External_Name => "morrow_program_logical_size";

   function Program_Schema_Json
     (Program : Program_Ptr;
      Out_Buf : access Buffer_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_program_schema_json";

   function Program_Reaches_Json
     (Program     : Program_Ptr;
      Export_Name : Morrow_Str;
      Out_Buf     : access Buffer_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_program_reaches_json";

   function Replay_Json
     (Program         : Program_Ptr;
      Transcript_Json : Morrow_Str;
      Out_Report_Json : access Buffer_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_replay_json";

   function Last_Error return Morrow_Str
     with Import => True, Convention => C, External_Name => "morrow_last_error";

   procedure Program_Free (Program : Program_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_program_free";

   --  Diagnostics
   function Diagnostics_Count (Diags : Diagnostics_Ptr) return Interfaces.C.size_t
     with Import => True, Convention => C, External_Name => "morrow_diagnostics_count";

   function Diagnostics_Json (Diags : Diagnostics_Ptr) return Morrow_Str
     with Import => True, Convention => C, External_Name => "morrow_diagnostics_json";

   procedure Diagnostics_Free (Diags : Diagnostics_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_diagnostics_free";

   --  Linking (deferred externs only; no C callback pointers required)
   function Linker_New return Linker_Ptr
     with Import => True, Convention => C, External_Name => "morrow_linker_new";

   function Linker_Defer
     (Linker         : Linker_Ptr;
      Qualified_Name : Morrow_Str) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_linker_defer";

   function Linker_Instantiate
     (Linker       : Linker_Ptr;
      Program      : Program_Ptr;
      Out_Instance : access Instance_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_linker_instantiate";

   procedure Linker_Free (Linker : Linker_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_linker_free";

   procedure Instance_Free (Instance : Instance_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_instance_free";

   --  Virtual machine execution
   function Vm_New return Vm_Ptr
     with Import => True, Convention => C, External_Name => "morrow_vm_new";

   function Vm_Set_Recording
     (Vm      : Vm_Ptr;
      Enabled : C_Bool) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_set_recording";

   function Vm_Take_Transcript_Json
     (Vm       : Vm_Ptr;
      Out_Json : access Buffer_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_take_transcript_json";

   function Vm_Call
     (Vm          : Vm_Ptr;
      Instance    : Instance_Ptr;
      Export_Name : Morrow_Str;
      Args        : System.Address;
      Argc        : Interfaces.C.size_t;
      Limits      : access constant Morrow_Limits;
      Out_Result  : access Value_Ptr;
      Out_Trap    : access Trap_Ptr;
      Out_Stats   : access Morrow_Stats) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_call";

   function Vm_Start
     (Vm          : Vm_Ptr;
      Instance    : Instance_Ptr;
      Export_Name : Morrow_Str;
      Args        : System.Address;
      Argc        : Interfaces.C.size_t;
      Limits      : access constant Morrow_Limits;
      Out_Trap    : access Trap_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_start";

   function Vm_Resume
     (Vm         : Vm_Ptr;
      Slice_Fuel : Interfaces.Unsigned_64;
      Out_Kind   : access Morrow_Step_Kind;
      Out_Result : access Value_Ptr;
      Out_Trap   : access Trap_Ptr;
      Out_Stats  : access Morrow_Stats) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_resume";

   function Vm_Pending_Call
     (Vm       : Vm_Ptr;
      Out_Name : access Morrow_Str;
      Out_Args : access System.Address;
      Out_Argc : access Interfaces.C.size_t) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_pending_call";

   function Vm_Provide
     (Vm        : Vm_Ptr;
      Reply     : Value_Ptr;
      Host_Fuel : Interfaces.Unsigned_64) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_provide";

   function Vm_Provide_Error
     (Vm      : Vm_Ptr;
      Message : Morrow_Str) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_vm_provide_error";

   procedure Vm_Cancel (Vm : Vm_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_vm_cancel";

   procedure Vm_Free (Vm : Vm_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_vm_free";

   --  Trap inspection
   function Trap_Kind_Get (Trap : Trap_Ptr) return Morrow_Trap_Kind
     with Import => True, Convention => C, External_Name => "morrow_trap_kind_get";

   function Trap_Message (Trap : Trap_Ptr) return Morrow_Str
     with Import => True, Convention => C, External_Name => "morrow_trap_message";

   function Trap_Json (Trap : Trap_Ptr) return Morrow_Str
     with Import => True, Convention => C, External_Name => "morrow_trap_json";

   function Trap_Stats (Trap : Trap_Ptr) return Morrow_Stats
     with Import => True, Convention => C, External_Name => "morrow_trap_stats";

   procedure Trap_Free (Trap : Trap_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_trap_free";

   --  Values (owned trees)
   function Value_Unit return Value_Ptr
     with Import => True, Convention => C, External_Name => "morrow_value_unit";

   function Value_Bool (V : C_Bool) return Value_Ptr
     with Import => True, Convention => C, External_Name => "morrow_value_bool";

   function Value_Int (V : Interfaces.Integer_64) return Value_Ptr
     with Import => True, Convention => C, External_Name => "morrow_value_int";

   function Value_Float
     (V       : Interfaces.C.double;
      Out_Val : access Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_float";

   function Value_String
     (S       : Morrow_Str;
      Out_Val : access Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_string";

   function Value_List_New return Value_Ptr
     with Import => True, Convention => C, External_Name => "morrow_value_list_new";

   function Value_List_Push
     (List : Value_Ptr;
      Elem : Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_list_push";

   function Value_Map_New return Value_Ptr
     with Import => True, Convention => C, External_Name => "morrow_value_map_new";

   function Value_Map_Insert_Int
     (Map : Value_Ptr;
      Key : Interfaces.Integer_64;
      Val : Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_map_insert_int";

   function Value_Map_Insert_Str
     (Map : Value_Ptr;
      Key : Morrow_Str;
      Val : Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_map_insert_str";

   function Value_Record_New
     (Type_Name   : Morrow_Str;
      Fields      : System.Address;
      Field_Count : Interfaces.C.size_t;
      Out_Val     : access Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_record_new";

   function Value_Variant_New
     (Type_Name    : Morrow_Str;
      Variant_Name : Morrow_Str;
      Fields       : System.Address;
      Field_Count  : Interfaces.C.size_t;
      Out_Val      : access Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_variant_new";

   --  Value inspection (borrowed views)
   function Value_Kind_Get (Val : Value_Ptr) return Morrow_Value_Kind
     with Import => True, Convention => C, External_Name => "morrow_value_kind_get";

   function Value_As_Bool
     (Val     : Value_Ptr;
      Out_Val : access C_Bool) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_as_bool";

   function Value_As_Int
     (Val     : Value_Ptr;
      Out_Val : access Interfaces.Integer_64) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_as_int";

   function Value_As_Float
     (Val     : Value_Ptr;
      Out_Val : access Interfaces.C.double) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_as_float";

   function Value_As_Str
     (Val     : Value_Ptr;
      Out_Val : access Morrow_Str) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_as_str";

   function Value_Len (Val : Value_Ptr) return Interfaces.C.size_t
     with Import => True, Convention => C, External_Name => "morrow_value_len";

   function Value_List_Get
     (Val   : Value_Ptr;
      Index : Interfaces.C.size_t) return Value_Ptr
     with Import => True, Convention => C, External_Name => "morrow_value_list_get";

   function Value_Field_Get
     (Val   : Value_Ptr;
      Index : Interfaces.C.size_t) return Value_Ptr
     with Import => True, Convention => C, External_Name => "morrow_value_field_get";

   function Value_Map_Entry
     (Val          : Value_Ptr;
      Index        : Interfaces.C.size_t;
      Out_Key_Kind : access Morrow_Value_Kind;
      Out_Int_Key  : access Interfaces.Integer_64;
      Out_Str_Key  : access Morrow_Str;
      Out_Value    : access Value_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_map_entry";

   function Value_Type_Name
     (Val     : Value_Ptr;
      Out_Val : access Morrow_Str) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_type_name";

   function Value_Variant_Name
     (Val     : Value_Ptr;
      Out_Val : access Morrow_Str) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_variant_name";

   function Value_Format_Canonical
     (Val     : Value_Ptr;
      Out_Buf : access Buffer_Ptr) return Morrow_Status
     with Import => True, Convention => C, External_Name => "morrow_value_format_canonical";

   procedure Value_Free (Val : Value_Ptr)
     with Import => True, Convention => C, External_Name => "morrow_value_free";

end Morrow_C;
