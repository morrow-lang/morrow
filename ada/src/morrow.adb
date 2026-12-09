--  Implementation of the idiomatic Ada 2012 RAII wrapper for Morrow.

with System;
with System.Storage_Elements;

package body Morrow is

   use Ada.Strings.Unbounded;
   use type Interfaces.C.size_t;
   use type Morrow_C.C_Bool;
   use type Morrow_C.Morrow_Status;
   use type Morrow_C.Morrow_Value_Kind;
   use type Morrow_C.Sources_Ptr;
   use type Morrow_C.Program_Ptr;
   use type Morrow_C.Diagnostics_Ptr;
   use type Morrow_C.Linker_Ptr;
   use type Morrow_C.Instance_Ptr;
   use type Morrow_C.Vm_Ptr;
   use type Morrow_C.Trap_Ptr;
   use type System.Address;

   type C_Value_Ptr_Array is array (Positive range <>) of aliased Morrow_C.Value_Ptr
     with Convention => C;

   --  -----------------------------------------------------------------------
   --  Internal helpers
   --  -----------------------------------------------------------------------

   function Abi_Version return Interfaces.Unsigned_32 is
   begin
      return Morrow_C.Abi_Version;
   end Abi_Version;

   function To_C_Bool (B : Boolean) return Morrow_C.C_Bool is
   begin
      if B then
         return Morrow_C.C_True;
      else
         return Morrow_C.C_False;
      end if;
   end To_C_Bool;

   function To_C_Str (Text : String) return Morrow_C.Morrow_Str is
   begin
      if Text'Length = 0 then
         return (Ptr => System.Null_Address, Len => 0);
      else
         return (Ptr => Text (Text'First)'Address, Len => Interfaces.C.size_t (Text'Length));
      end if;
   end To_C_Str;

   function Copy_C_Str (View : Morrow_C.Morrow_Str) return String is
   begin
      if View.Ptr = System.Null_Address or else View.Len = 0 then
         return "";
      end if;
      declare
         Len : constant Natural := Natural (View.Len);
         Buf : String (1 .. Len);
         for Buf'Address use View.Ptr;
         pragma Import (Ada, Buf);
      begin
         return Buf;
      end;
   end Copy_C_Str;

   function Take_Buffer_String (Buf : Morrow_C.Buffer_Ptr) return String is
      View : constant Morrow_C.Morrow_Bytes := Morrow_C.Buffer_Bytes (Buf);
   begin
      if View.Ptr = System.Null_Address or else View.Len = 0 then
         Morrow_C.Buffer_Free (Buf);
         return "";
      end if;
      declare
         Len  : constant Natural := Natural (View.Len);
         Raw  : String (1 .. Len);
         for Raw'Address use View.Ptr;
         pragma Import (Ada, Raw);
         Copy : constant String := Raw;
      begin
         Morrow_C.Buffer_Free (Buf);
         return Copy;
      end;
   end Take_Buffer_String;

   function Take_Buffer_Bytes (Buf : Morrow_C.Buffer_Ptr) return Byte_Array is
      View : constant Morrow_C.Morrow_Bytes := Morrow_C.Buffer_Bytes (Buf);
   begin
      if View.Ptr = System.Null_Address or else View.Len = 0 then
         Morrow_C.Buffer_Free (Buf);
         return (1 .. 0 => 0);
      end if;
      declare
         Len  : constant Natural := Natural (View.Len);
         Raw  : Byte_Array (1 .. Len);
         for Raw'Address use View.Ptr;
         pragma Import (Ada, Raw);
         Copy : constant Byte_Array := Raw;
      begin
         Morrow_C.Buffer_Free (Buf);
         return Copy;
      end;
   end Take_Buffer_Bytes;

   function Map_Status (Raw : Morrow_C.Morrow_Status) return Status_Code is
   begin
      case Raw is
         when Morrow_C.MORROW_OK               => return Status_Ok;
         when Morrow_C.MORROW_ERR_INVALID_ARG  => return Status_Invalid_Arg;
         when Morrow_C.MORROW_ERR_COMPILE      => return Status_Compile;
         when Morrow_C.MORROW_ERR_LINK         => return Status_Link;
         when Morrow_C.MORROW_ERR_TRAP         => return Status_Trap;
         when Morrow_C.MORROW_ERR_TYPE         => return Status_Type;
         when Morrow_C.MORROW_ERR_NOT_FOUND    => return Status_Not_Found;
         when Morrow_C.MORROW_ERR_REENTRANT    => return Status_Reentrant;
         when Morrow_C.MORROW_ERR_BAD_BYTECODE => return Status_Bad_Bytecode;
         when Morrow_C.MORROW_ERR_UTF8         => return Status_Utf8;
         when Morrow_C.MORROW_ERR_NON_FINITE   => return Status_Non_Finite;
         when Morrow_C.MORROW_ERR_BAD_STATE    => return Status_Bad_State;
         when Morrow_C.MORROW_ERR_CHECKPOINT   => return Status_Checkpoint;
         when others                           => return Status_Internal;
      end case;
   end Map_Status;

   function Map_Trap_Kind (Raw : Morrow_C.Morrow_Trap_Kind) return Trap_Kind is
   begin
      case Raw is
         when Morrow_C.MORROW_TRAP_NONE                => return Trap_None;
         when Morrow_C.MORROW_TRAP_OUT_OF_FUEL         => return Trap_Out_Of_Fuel;
         when Morrow_C.MORROW_TRAP_OUT_OF_MEMORY       => return Trap_Out_Of_Memory;
         when Morrow_C.MORROW_TRAP_CALL_DEPTH_EXCEEDED => return Trap_Call_Depth_Exceeded;
         when Morrow_C.MORROW_TRAP_INTEGER_OVERFLOW    => return Trap_Integer_Overflow;
         when Morrow_C.MORROW_TRAP_DIVISION_BY_ZERO    => return Trap_Division_By_Zero;
         when Morrow_C.MORROW_TRAP_FLOAT_NOT_FINITE    => return Trap_Float_Not_Finite;
         when Morrow_C.MORROW_TRAP_INDEX_OUT_OF_BOUNDS => return Trap_Index_Out_Of_Bounds;
         when Morrow_C.MORROW_TRAP_KEY_NOT_FOUND       => return Trap_Key_Not_Found;
         when Morrow_C.MORROW_TRAP_HOST_ERROR          => return Trap_Host_Error;
         when Morrow_C.MORROW_TRAP_HOST_TYPE_MISMATCH  => return Trap_Host_Type_Mismatch;
         when Morrow_C.MORROW_TRAP_BAD_BYTECODE        => return Trap_Bad_Bytecode;
         when Morrow_C.MORROW_TRAP_ASSERTION_FAILED    => return Trap_Assertion_Failed;
         when others                                   => return Trap_None;
      end case;
   end Map_Trap_Kind;

   function Map_Value_Kind (Raw : Morrow_C.Morrow_Value_Kind) return Value_Kind is
   begin
      case Raw is
         when Morrow_C.MORROW_VAL_UNIT    => return Val_Unit;
         when Morrow_C.MORROW_VAL_BOOL    => return Val_Bool;
         when Morrow_C.MORROW_VAL_INT     => return Val_Int;
         when Morrow_C.MORROW_VAL_FLOAT   => return Val_Float;
         when Morrow_C.MORROW_VAL_STRING  => return Val_String;
         when Morrow_C.MORROW_VAL_LIST    => return Val_List;
         when Morrow_C.MORROW_VAL_MAP     => return Val_Map;
         when Morrow_C.MORROW_VAL_RECORD  => return Val_Record;
         when Morrow_C.MORROW_VAL_VARIANT => return Val_Variant;
         when others                      => raise Internal_Error with "unknown value kind";
      end case;
   end Map_Value_Kind;

   procedure Check_Status (Raw : Morrow_C.Morrow_Status; Context : String) is
   begin
      case Raw is
         when Morrow_C.MORROW_OK =>
            null;
         when Morrow_C.MORROW_ERR_INVALID_ARG =>
            raise Invalid_Arg_Error with Context;
         when Morrow_C.MORROW_ERR_LINK =>
            raise Link_Error with Context;
         when Morrow_C.MORROW_ERR_TYPE =>
            raise Type_Error with Context;
         when Morrow_C.MORROW_ERR_NOT_FOUND =>
            raise Not_Found_Error with Context;
         when Morrow_C.MORROW_ERR_REENTRANT =>
            raise Reentrant_Error with Context;
         when Morrow_C.MORROW_ERR_BAD_BYTECODE =>
            raise Bad_Bytecode_Error with Context;
         when Morrow_C.MORROW_ERR_UTF8 =>
            raise Utf8_Error with Context;
         when Morrow_C.MORROW_ERR_NON_FINITE =>
            raise Non_Finite_Error with Context;
         when Morrow_C.MORROW_ERR_BAD_STATE =>
            raise Bad_State_Error with Context;
         when Morrow_C.MORROW_ERR_CHECKPOINT =>
            raise Checkpoint_Error with Context;
         when others =>
            raise Internal_Error with Context;
      end case;
   end Check_Status;

   function From_C_Stats (S : Morrow_C.Morrow_Stats) return Run_Stats is
   begin
      return (Fuel_Used => S.Fuel_Used, Mem_Peak => S.Mem_Peak);
   end From_C_Stats;

   function Take_Trap (Raw : Morrow_C.Trap_Ptr) return Trap_Info is
      Info : Trap_Info;
   begin
      if Raw /= Morrow_C.Null_Trap then
         Info.Kind := Map_Trap_Kind (Morrow_C.Trap_Kind_Get (Raw));
         Info.Message := To_Unbounded_String (Copy_C_Str (Morrow_C.Trap_Message (Raw)));
         Info.Json := To_Unbounded_String (Copy_C_Str (Morrow_C.Trap_Json (Raw)));
         Info.Stats := From_C_Stats (Morrow_C.Trap_Stats (Raw));
         Morrow_C.Trap_Free (Raw);
      end if;
      return Info;
   end Take_Trap;

   function Release (V : in out Value) return Morrow_C.Value_Ptr is
      Raw : constant Morrow_C.Value_Ptr := V.Ctrl.Handle;
   begin
      V.Ctrl.Handle := Morrow_C.Null_Value;
      return Raw;
   end Release;

   --  -----------------------------------------------------------------------
   --  Controlled lifecycle hooks
   --  -----------------------------------------------------------------------

   overriding procedure Finalize (Self : in out Value_Ctrl) is
   begin
      if Self.Handle /= Morrow_C.Null_Value then
         Morrow_C.Value_Free (Self.Handle);
         Self.Handle := Morrow_C.Null_Value;
      end if;
   end Finalize;

   overriding procedure Finalize (Self : in out Field_List_Ctrl) is
   begin
      for Item of Self.Items loop
         if Item /= Morrow_C.Null_Value then
            Morrow_C.Value_Free (Item);
         end if;
      end loop;
      Self.Items.Clear;
   end Finalize;

   overriding procedure Finalize (Self : in out Program_Ctrl) is
   begin
      if Self.Handle /= Morrow_C.Null_Program then
         Morrow_C.Program_Free (Self.Handle);
         Self.Handle := Morrow_C.Null_Program;
      end if;
   end Finalize;

   overriding procedure Initialize (Self : in out Source_Set_Ctrl) is
   begin
      Self.Handle := Morrow_C.Sources_New;
      if Self.Handle = Morrow_C.Null_Sources then
         raise Internal_Error with "morrow_sources_new returned null";
      end if;
   end Initialize;

   overriding procedure Finalize (Self : in out Source_Set_Ctrl) is
   begin
      if Self.Handle /= Morrow_C.Null_Sources then
         Morrow_C.Sources_Free (Self.Handle);
         Self.Handle := Morrow_C.Null_Sources;
      end if;
   end Finalize;

   overriding procedure Finalize (Self : in out Instance_Ctrl) is
   begin
      if Self.Handle /= Morrow_C.Null_Instance then
         Morrow_C.Instance_Free (Self.Handle);
         Self.Handle := Morrow_C.Null_Instance;
      end if;
   end Finalize;

   overriding procedure Initialize (Self : in out Linker_Ctrl) is
   begin
      Self.Handle := Morrow_C.Linker_New;
      if Self.Handle = Morrow_C.Null_Linker then
         raise Internal_Error with "morrow_linker_new returned null";
      end if;
   end Initialize;

   overriding procedure Finalize (Self : in out Linker_Ctrl) is
   begin
      if Self.Handle /= Morrow_C.Null_Linker then
         Morrow_C.Linker_Free (Self.Handle);
         Self.Handle := Morrow_C.Null_Linker;
      end if;
   end Finalize;

   overriding procedure Initialize (Self : in out Vm_Ctrl) is
   begin
      Self.Handle := Morrow_C.Vm_New;
      if Self.Handle = Morrow_C.Null_Vm then
         raise Internal_Error with "morrow_vm_new returned null";
      end if;
   end Initialize;

   overriding procedure Finalize (Self : in out Vm_Ctrl) is
   begin
      if Self.Handle /= Morrow_C.Null_Vm then
         Morrow_C.Vm_Free (Self.Handle);
         Self.Handle := Morrow_C.Null_Vm;
      end if;
   end Finalize;

   --  -----------------------------------------------------------------------
   --  Values
   --  -----------------------------------------------------------------------

   function Make_Unit return Value is
      Raw : constant Morrow_C.Value_Ptr := Morrow_C.Value_Unit;
   begin
      if Raw = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Unit";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Raw;
      end return;
   end Make_Unit;

   function Make_Bool (V : Boolean) return Value is
      Raw : constant Morrow_C.Value_Ptr := Morrow_C.Value_Bool (To_C_Bool (V));
   begin
      if Raw = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Bool";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Raw;
      end return;
   end Make_Bool;

   function Make_Int (V : Interfaces.Integer_64) return Value is
      Raw : constant Morrow_C.Value_Ptr := Morrow_C.Value_Int (V);
   begin
      if Raw = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Int";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Raw;
      end return;
   end Make_Int;

   function Make_Float (V : Interfaces.C.double) return Value is
      Out_Val : aliased Morrow_C.Value_Ptr := Morrow_C.Null_Value;
   begin
      Check_Status (Morrow_C.Value_Float (V, Out_Val'Access), "Make_Float");
      if Out_Val = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Float";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Out_Val;
      end return;
   end Make_Float;

   function Make_String (S : String) return Value is
      Out_Val : aliased Morrow_C.Value_Ptr := Morrow_C.Null_Value;
   begin
      Check_Status (Morrow_C.Value_String (To_C_Str (S), Out_Val'Access), "Make_String");
      if Out_Val = Morrow_C.Null_Value then
         raise Internal_Error with "Make_String";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Out_Val;
      end return;
   end Make_String;

   function Make_List return Value is
      Raw : constant Morrow_C.Value_Ptr := Morrow_C.Value_List_New;
   begin
      if Raw = Morrow_C.Null_Value then
         raise Internal_Error with "Make_List";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Raw;
      end return;
   end Make_List;

   function Make_Map return Value is
      Raw : constant Morrow_C.Value_Ptr := Morrow_C.Value_Map_New;
   begin
      if Raw = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Map";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Raw;
      end return;
   end Make_Map;

   procedure Push (List : in out Value; Elem : in out Value) is
      Raw : constant Morrow_C.Value_Ptr := Release (Elem);
   begin
      Check_Status (Morrow_C.Value_List_Push (List.Ctrl.Handle, Raw), "Push");
   end Push;

   procedure Insert_Int
     (Map : in out Value;
      Key : Interfaces.Integer_64;
      Val : in out Value)
   is
      Raw : constant Morrow_C.Value_Ptr := Release (Val);
   begin
      Check_Status (Morrow_C.Value_Map_Insert_Int (Map.Ctrl.Handle, Key, Raw), "Insert_Int");
   end Insert_Int;

   procedure Insert_Str
     (Map : in out Value;
      Key : String;
      Val : in out Value)
   is
      Raw : constant Morrow_C.Value_Ptr := Release (Val);
   begin
      Check_Status (Morrow_C.Value_Map_Insert_Str (Map.Ctrl.Handle, To_C_Str (Key), Raw), "Insert_Str");
   end Insert_Str;

   procedure Append (Fields : in out Field_List; Field : in out Value) is
      Raw : constant Morrow_C.Value_Ptr := Release (Field);
   begin
      Fields.Ctrl.Items.Append (Raw);
   end Append;

   function Make_Record (Type_Name : String; Fields : in out Field_List) return Value is
      Count   : constant Natural := Natural (Fields.Ctrl.Items.Length);
      Out_Val : aliased Morrow_C.Value_Ptr := Morrow_C.Null_Value;
   begin
      if Count = 0 then
         Check_Status
           (Morrow_C.Value_Record_New (To_C_Str (Type_Name), System.Null_Address, 0, Out_Val'Access),
            "Make_Record");
      else
         declare
            Ptrs : C_Value_Ptr_Array (1 .. Count);
         begin
            for I in 1 .. Count loop
               Ptrs (I) := Fields.Ctrl.Items.Element (I);
            end loop;
            --  C consumes every handle even on failure.
            Fields.Ctrl.Items.Clear;
            Check_Status
              (Morrow_C.Value_Record_New
                 (To_C_Str (Type_Name),
                  Ptrs (Ptrs'First)'Address,
                  Interfaces.C.size_t (Count),
                  Out_Val'Access),
               "Make_Record");
         end;
      end if;
      if Out_Val = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Record";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Out_Val;
      end return;
   end Make_Record;

   function Make_Variant (Type_Name : String; Variant_Name : String) return Value is
      Out_Val : aliased Morrow_C.Value_Ptr := Morrow_C.Null_Value;
   begin
      Check_Status
        (Morrow_C.Value_Variant_New
           (To_C_Str (Type_Name), To_C_Str (Variant_Name), System.Null_Address, 0, Out_Val'Access),
         "Make_Variant");
      if Out_Val = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Variant";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Out_Val;
      end return;
   end Make_Variant;

   function Make_Variant
     (Type_Name    : String;
      Variant_Name : String;
      Fields       : in out Field_List) return Value
   is
      Count   : constant Natural := Natural (Fields.Ctrl.Items.Length);
      Out_Val : aliased Morrow_C.Value_Ptr := Morrow_C.Null_Value;
   begin
      if Count = 0 then
         return Make_Variant (Type_Name, Variant_Name);
      end if;
      declare
         Ptrs : C_Value_Ptr_Array (1 .. Count);
      begin
         for I in 1 .. Count loop
            Ptrs (I) := Fields.Ctrl.Items.Element (I);
         end loop;
         --  C consumes every handle even on failure.
         Fields.Ctrl.Items.Clear;
         Check_Status
           (Morrow_C.Value_Variant_New
              (To_C_Str (Type_Name),
               To_C_Str (Variant_Name),
               Ptrs (Ptrs'First)'Address,
               Interfaces.C.size_t (Count),
               Out_Val'Access),
            "Make_Variant");
      end;
      if Out_Val = Morrow_C.Null_Value then
         raise Internal_Error with "Make_Variant";
      end if;
      return Result : Value do
         Result.Ctrl.Handle := Out_Val;
      end return;
   end Make_Variant;

   function Make_Some (Inner : in out Value) return Value is
      Fields : Field_List;
   begin
      Append (Fields, Inner);
      return Make_Variant ("Option", "Some", Fields);
   end Make_Some;

   function Make_None return Value is
   begin
      return Make_Variant ("Option", "None");
   end Make_None;

   function Make_Ok (Inner : in out Value) return Value is
      Fields : Field_List;
   begin
      Append (Fields, Inner);
      return Make_Variant ("Result", "Ok", Fields);
   end Make_Ok;

   function Make_Err (Inner : in out Value) return Value is
      Fields : Field_List;
   begin
      Append (Fields, Inner);
      return Make_Variant ("Result", "Err", Fields);
   end Make_Err;

   function View (V : Value) return Value_Ref is
   begin
      return (Handle => V.Ctrl.Handle);
   end View;

   function Is_Valid (V : Value) return Boolean is
   begin
      return V.Ctrl.Handle /= Morrow_C.Null_Value;
   end Is_Valid;

   function Is_Valid (V : Value_Ref) return Boolean is
   begin
      return V.Handle /= Morrow_C.Null_Value;
   end Is_Valid;

   function Kind (V : Value_Ref) return Value_Kind is
   begin
      return Map_Value_Kind (Morrow_C.Value_Kind_Get (V.Handle));
   end Kind;

   function As_Bool (V : Value_Ref) return Boolean is
      Out_Val : aliased Morrow_C.C_Bool := Morrow_C.C_False;
   begin
      Check_Status (Morrow_C.Value_As_Bool (V.Handle, Out_Val'Access), "As_Bool");
      return Out_Val /= Morrow_C.C_False;
   end As_Bool;

   function As_Int (V : Value_Ref) return Interfaces.Integer_64 is
      Out_Val : aliased Interfaces.Integer_64 := 0;
   begin
      Check_Status (Morrow_C.Value_As_Int (V.Handle, Out_Val'Access), "As_Int");
      return Out_Val;
   end As_Int;

   function As_Float (V : Value_Ref) return Interfaces.C.double is
      Out_Val : aliased Interfaces.C.double := 0.0;
   begin
      Check_Status (Morrow_C.Value_As_Float (V.Handle, Out_Val'Access), "As_Float");
      return Out_Val;
   end As_Float;

   function As_String (V : Value_Ref) return String is
      Out_Val : aliased Morrow_C.Morrow_Str;
   begin
      Check_Status (Morrow_C.Value_As_Str (V.Handle, Out_Val'Access), "As_String");
      return Copy_C_Str (Out_Val);
   end As_String;

   function Length (V : Value_Ref) return Natural is
   begin
      return Natural (Morrow_C.Value_Len (V.Handle));
   end Length;

   function List_Get (V : Value_Ref; Index : Natural) return Value_Ref is
   begin
      return (Handle => Morrow_C.Value_List_Get (V.Handle, Interfaces.C.size_t (Index)));
   end List_Get;

   function Field_Get (V : Value_Ref; Index : Natural) return Value_Ref is
   begin
      return (Handle => Morrow_C.Value_Field_Get (V.Handle, Interfaces.C.size_t (Index)));
   end Field_Get;

   function Get_Map_Entry (V : Value_Ref; Index : Natural) return Map_Entry is
      Key_Kind : aliased Morrow_C.Morrow_Value_Kind := Morrow_C.MORROW_VAL_UNIT;
      Int_Key  : aliased Interfaces.Integer_64 := 0;
      Str_Key  : aliased Morrow_C.Morrow_Str;
      Val_Ptr  : aliased Morrow_C.Value_Ptr := Morrow_C.Null_Value;
      Entry_V  : Map_Entry;
   begin
      Check_Status
        (Morrow_C.Value_Map_Entry
           (V.Handle,
            Interfaces.C.size_t (Index),
            Key_Kind'Access,
            Int_Key'Access,
            Str_Key'Access,
            Val_Ptr'Access),
         "Get_Map_Entry");
      if Key_Kind = Morrow_C.MORROW_VAL_STRING then
         Entry_V.Key_Kind := Key_String;
         Entry_V.Str_Key := To_Unbounded_String (Copy_C_Str (Str_Key));
      else
         Entry_V.Key_Kind := Key_Int;
         Entry_V.Int_Key := Int_Key;
      end if;
      Entry_V.Val := (Handle => Val_Ptr);
      return Entry_V;
   end Get_Map_Entry;

   function Type_Name (V : Value_Ref) return String is
      Out_Val : aliased Morrow_C.Morrow_Str;
   begin
      Check_Status (Morrow_C.Value_Type_Name (V.Handle, Out_Val'Access), "Type_Name");
      return Copy_C_Str (Out_Val);
   end Type_Name;

   function Variant_Name (V : Value_Ref) return String is
      Out_Val : aliased Morrow_C.Morrow_Str;
   begin
      Check_Status (Morrow_C.Value_Variant_Name (V.Handle, Out_Val'Access), "Variant_Name");
      return Copy_C_Str (Out_Val);
   end Variant_Name;

   function Format_Canonical (V : Value_Ref) return String is
      Buf : aliased Morrow_C.Buffer_Ptr := Morrow_C.Null_Buffer;
   begin
      Check_Status (Morrow_C.Value_Format_Canonical (V.Handle, Buf'Access), "Format_Canonical");
      return Take_Buffer_String (Buf);
   end Format_Canonical;

   function Clone (V : Value_Ref) return Value is
   begin
      case Kind (V) is
         when Val_Unit =>
            return Make_Unit;
         when Val_Bool =>
            return Make_Bool (As_Bool (V));
         when Val_Int =>
            return Make_Int (As_Int (V));
         when Val_Float =>
            return Make_Float (As_Float (V));
         when Val_String =>
            return Make_String (As_String (V));
         when Val_List =>
            return Result : Value := Make_List do
               for I in 0 .. Length (V) - 1 loop
                  declare
                     Elem : Value := Clone (List_Get (V, I));
                  begin
                     Push (Result, Elem);
                  end;
               end loop;
            end return;
         when Val_Map =>
            return Result : Value := Make_Map do
               for I in 0 .. Length (V) - 1 loop
                  declare
                     E    : constant Map_Entry := Get_Map_Entry (V, I);
                     Copy : Value := Clone (E.Val);
                  begin
                     if E.Key_Kind = Key_String then
                        Insert_Str (Result, To_String (E.Str_Key), Copy);
                     else
                        Insert_Int (Result, E.Int_Key, Copy);
                     end if;
                  end;
               end loop;
            end return;
         when Val_Record =>
            declare
               Fields : Field_List;
            begin
               for I in 0 .. Length (V) - 1 loop
                  declare
                     Copy : Value := Clone (Field_Get (V, I));
                  begin
                     Append (Fields, Copy);
                  end;
               end loop;
               return Make_Record (Type_Name (V), Fields);
            end;
         when Val_Variant =>
            declare
               Fields : Field_List;
            begin
               for I in 0 .. Length (V) - 1 loop
                  declare
                     Copy : Value := Clone (Field_Get (V, I));
                  begin
                     Append (Fields, Copy);
                  end;
               end loop;
               return Make_Variant (Type_Name (V), Variant_Name (V), Fields);
            end;
      end case;
   end Clone;

   --  -----------------------------------------------------------------------
   --  Source_Set & Program
   --  -----------------------------------------------------------------------

   procedure Add (Sources : in out Source_Set; Name : String; Text : String) is
   begin
      Check_Status
        (Morrow_C.Sources_Add (Sources.Ctrl.Handle, To_C_Str (Name), To_C_Str (Text)),
         "Source_Set.Add");
   end Add;

   function Compile (Sources : Source_Set; Root_Module : String) return Compile_Result is
      Prog   : aliased Morrow_C.Program_Ptr := Morrow_C.Null_Program;
      Diags  : aliased Morrow_C.Diagnostics_Ptr := Morrow_C.Null_Diagnostics;
      Status : constant Morrow_C.Morrow_Status :=
        Morrow_C.Compile (Sources.Ctrl.Handle, To_C_Str (Root_Module), Prog'Access, Diags'Access);
   begin
      if Status = Morrow_C.MORROW_OK then
         Morrow_C.Diagnostics_Free (Diags);
         if Prog = Morrow_C.Null_Program then
            raise Internal_Error with "Compile returned null program";
         end if;
         return Result : Compile_Result do
            Result.Ok := True;
            Result.Prog.Ctrl.Handle := Prog;
         end return;
      elsif Status = Morrow_C.MORROW_ERR_COMPILE then
         declare
            Json : constant String :=
              (if Diags /= Morrow_C.Null_Diagnostics
               then Copy_C_Str (Morrow_C.Diagnostics_Json (Diags))
               else "");
         begin
            Morrow_C.Diagnostics_Free (Diags);
            return Result : Compile_Result do
               Result.Ok := False;
               Result.Diagnostics_Json := To_Unbounded_String (Json);
            end return;
         end;
      else
         Morrow_C.Diagnostics_Free (Diags);
         Check_Status (Status, "Compile");
         raise Internal_Error with "Compile";
      end if;
   end Compile;

   function Load_Program (Image : Byte_Array) return Program is
      Prog : aliased Morrow_C.Program_Ptr := Morrow_C.Null_Program;
      Addr : constant System.Address :=
        (if Image'Length = 0 then System.Null_Address else Image (Image'First)'Address);
   begin
      Check_Status
        (Morrow_C.Program_Load (Addr, Interfaces.C.size_t (Image'Length), Prog'Access),
         "Load_Program");
      if Prog = Morrow_C.Null_Program then
         raise Internal_Error with "Load_Program";
      end if;
      return Result : Program do
         Result.Ctrl.Handle := Prog;
      end return;
   end Load_Program;

   function Encode (Prog : Program) return Byte_Array is
      Buf : aliased Morrow_C.Buffer_Ptr := Morrow_C.Null_Buffer;
   begin
      Check_Status (Morrow_C.Program_Encode (Prog.Ctrl.Handle, Buf'Access), "Encode");
      return Take_Buffer_Bytes (Buf);
   end Encode;

   function Logical_Size (Prog : Program) return Interfaces.Unsigned_64 is
   begin
      return Morrow_C.Program_Logical_Size (Prog.Ctrl.Handle);
   end Logical_Size;

   function Schema_Json (Prog : Program) return String is
      Buf : aliased Morrow_C.Buffer_Ptr := Morrow_C.Null_Buffer;
   begin
      Check_Status (Morrow_C.Program_Schema_Json (Prog.Ctrl.Handle, Buf'Access), "Schema_Json");
      return Take_Buffer_String (Buf);
   end Schema_Json;

   function Export_Reaches_Json (Prog : Program; Export_Name : String) return String is
      Buf : aliased Morrow_C.Buffer_Ptr := Morrow_C.Null_Buffer;
   begin
      Check_Status
        (Morrow_C.Program_Reaches_Json (Prog.Ctrl.Handle, To_C_Str (Export_Name), Buf'Access),
         "Export_Reaches_Json");
      return Take_Buffer_String (Buf);
   end Export_Reaches_Json;

   function Replay_Json (Prog : Program; Transcript_Json : String) return Replay_Result is
      Buf    : aliased Morrow_C.Buffer_Ptr := Morrow_C.Null_Buffer;
      Status : constant Morrow_C.Morrow_Status :=
        Morrow_C.Replay_Json (Prog.Ctrl.Handle, To_C_Str (Transcript_Json), Buf'Access);
      Res    : Replay_Result;
   begin
      Res.Status := Map_Status (Status);
      if Status = Morrow_C.MORROW_OK then
         Res.Ok := True;
         Res.Report_Json := To_Unbounded_String (Take_Buffer_String (Buf));
      else
         Res.Ok := False;
         Res.Error_Message := To_Unbounded_String (Copy_C_Str (Morrow_C.Last_Error));
      end if;
      return Res;
   end Replay_Json;

   --  -----------------------------------------------------------------------
   --  Linker, Instance & Vm
   --  -----------------------------------------------------------------------

   procedure Defer_Extern (Self : in out Linker; Qualified_Name : String) is
   begin
      Check_Status
        (Morrow_C.Linker_Defer (Self.Ctrl.Handle, To_C_Str (Qualified_Name)),
         "Defer_Extern");
   end Defer_Extern;

   function Instantiate (Self : Linker; Prog : Program) return Instance is
      Inst : aliased Morrow_C.Instance_Ptr := Morrow_C.Null_Instance;
   begin
      Check_Status
        (Morrow_C.Linker_Instantiate (Self.Ctrl.Handle, Prog.Ctrl.Handle, Inst'Access),
         "Instantiate");
      if Inst = Morrow_C.Null_Instance then
         raise Internal_Error with "Instantiate";
      end if;
      return Result : Instance do
         Result.Ctrl.Handle := Inst;
      end return;
   end Instantiate;

   procedure Set_Recording (Self : in out Vm; Enabled : Boolean) is
   begin
      Check_Status
        (Morrow_C.Vm_Set_Recording (Self.Ctrl.Handle, To_C_Bool (Enabled)),
         "Set_Recording");
   end Set_Recording;

   function Take_Transcript_Json (Self : in out Vm) return String is
      Buf : aliased Morrow_C.Buffer_Ptr := Morrow_C.Null_Buffer;
   begin
      Check_Status
        (Morrow_C.Vm_Take_Transcript_Json (Self.Ctrl.Handle, Buf'Access),
         "Take_Transcript_Json");
      return Take_Buffer_String (Buf);
   end Take_Transcript_Json;

   function Start_Internal
     (Self        : in out Vm;
      Inst        : Instance;
      Export_Name : String;
      Args        : Value_Ref_Array;
      Limits_Ptr  : access constant Morrow_C.Morrow_Limits) return Start_Result
   is
      Trap   : aliased Morrow_C.Trap_Ptr := Morrow_C.Null_Trap;
      Status : Morrow_C.Morrow_Status;
      Res    : Start_Result;
   begin
      if Args'Length = 0 then
         Status := Morrow_C.Vm_Start
           (Self.Ctrl.Handle,
            Inst.Ctrl.Handle,
            To_C_Str (Export_Name),
            System.Null_Address,
            0,
            Limits_Ptr,
            Trap'Access);
      else
         declare
            Ptrs : C_Value_Ptr_Array (1 .. Args'Length);
            Idx  : Positive := 1;
         begin
            for A of Args loop
               Ptrs (Idx) := A.Handle;
               if Idx < Args'Length then
                  Idx := Idx + 1;
               end if;
            end loop;
            Status := Morrow_C.Vm_Start
              (Self.Ctrl.Handle,
               Inst.Ctrl.Handle,
               To_C_Str (Export_Name),
               Ptrs (Ptrs'First)'Address,
               Interfaces.C.size_t (Args'Length),
               Limits_Ptr,
               Trap'Access);
         end;
      end if;

      if Status = Morrow_C.MORROW_ERR_TRAP and then Trap /= Morrow_C.Null_Trap then
         Res.Ok := False;
         Res.Trap := Take_Trap (Trap);
         return Res;
      end if;
      Check_Status (Status, "Vm.Start");
      Res.Ok := True;
      return Res;
   end Start_Internal;

   function Start
     (Self        : in out Vm;
      Inst        : Instance;
      Export_Name : String;
      Args        : Value_Ref_Array := No_Args) return Start_Result
   is
   begin
      return Start_Internal (Self, Inst, Export_Name, Args, null);
   end Start;

   function Start
     (Self        : in out Vm;
      Inst        : Instance;
      Export_Name : String;
      Args        : Value_Ref_Array;
      Budget      : Limits) return Start_Result
   is
      C_Lim : aliased constant Morrow_C.Morrow_Limits :=
        (Fuel         => Budget.Fuel,
         Memory_Bytes => Budget.Memory_Bytes,
         Call_Depth   => Budget.Call_Depth);
   begin
      return Start_Internal (Self, Inst, Export_Name, Args, C_Lim'Access);
   end Start;

   function Resume
     (Self       : in out Vm;
      Slice_Fuel : Interfaces.Unsigned_64 := Interfaces.Unsigned_64'Last) return Step_Result
   is
      Raw_Kind : aliased Morrow_C.Morrow_Step_Kind := Morrow_C.MORROW_STEP_DONE;
      Raw_Val  : aliased Morrow_C.Value_Ptr := Morrow_C.Null_Value;
      Raw_Trap : aliased Morrow_C.Trap_Ptr := Morrow_C.Null_Trap;
      C_Stats  : aliased Morrow_C.Morrow_Stats;
      Status   : constant Morrow_C.Morrow_Status :=
        Morrow_C.Vm_Resume
          (Self.Ctrl.Handle,
           Slice_Fuel,
           Raw_Kind'Access,
           Raw_Val'Access,
           Raw_Trap'Access,
           C_Stats'Access);
   begin
      if Status = Morrow_C.MORROW_ERR_TRAP and then Raw_Trap /= Morrow_C.Null_Trap then
         return Result : Step_Result do
            Result.Kind := Step_Trap;
            Result.Trap := Take_Trap (Raw_Trap);
         end return;
      end if;
      Check_Status (Status, "Vm.Resume");

      return Result : Step_Result do
         case Raw_Kind is
            when Morrow_C.MORROW_STEP_DONE =>
               Result.Kind := Step_Done;
               Result.Val.Ctrl.Handle := Raw_Val;
               Result.Stats := From_C_Stats (C_Stats);
            when Morrow_C.MORROW_STEP_YIELDED =>
               Result.Kind := Step_Yielded;
            when Morrow_C.MORROW_STEP_HOST_CALL =>
               Result.Kind := Step_Host_Call;
            when others =>
               raise Internal_Error with "unknown step kind";
         end case;
      end return;
   end Resume;

   function Pending_Call (Self : Vm) return Pending_Call_Info is
      use System.Storage_Elements;
      Raw_Name  : aliased Morrow_C.Morrow_Str;
      Args_Addr : aliased System.Address := System.Null_Address;
      Argc      : aliased Interfaces.C.size_t := 0;
   begin
      Check_Status
        (Morrow_C.Vm_Pending_Call (Self.Ctrl.Handle, Raw_Name'Access, Args_Addr'Access, Argc'Access),
         "Vm.Pending_Call");
      declare
         Count  : constant Natural := Natural (Argc);
         Stride : constant System.Storage_Elements.Storage_Offset :=
           System.Storage_Elements.Storage_Offset (Morrow_C.Value_Ptr'Size / System.Storage_Unit);
         Info   : Pending_Call_Info (Arg_Count => Count);
      begin
         Info.Name := To_Unbounded_String (Copy_C_Str (Raw_Name));
         for I in 1 .. Count loop
            declare
               Elem_Addr : constant System.Address :=
                 Args_Addr + System.Storage_Elements.Storage_Offset (I - 1) * Stride;
               Ptr : Morrow_C.Value_Ptr;
               for Ptr'Address use Elem_Addr;
               pragma Import (Ada, Ptr);
            begin
               Info.Args (I) := (Handle => Ptr);
            end;
         end loop;
         return Info;
      end;
   end Pending_Call;

   function Provide
     (Self      : in out Vm;
      Reply     : in out Value;
      Host_Fuel : Interfaces.Unsigned_64 := 0) return Status_Code
   is
      Raw    : constant Morrow_C.Value_Ptr := Release (Reply);
      Status : constant Morrow_C.Morrow_Status := Morrow_C.Vm_Provide (Self.Ctrl.Handle, Raw, Host_Fuel);
   begin
      if Status = Morrow_C.MORROW_OK or else Status = Morrow_C.MORROW_ERR_TRAP then
         return Map_Status (Status);
      end if;
      Check_Status (Status, "Vm.Provide");
      return Status_Ok;
   end Provide;

   function Provide_Error
     (Self    : in out Vm;
      Message : String) return Status_Code
   is
      Status : constant Morrow_C.Morrow_Status :=
        Morrow_C.Vm_Provide_Error (Self.Ctrl.Handle, To_C_Str (Message));
   begin
      if Status = Morrow_C.MORROW_OK or else Status = Morrow_C.MORROW_ERR_TRAP then
         return Map_Status (Status);
      end if;
      Check_Status (Status, "Vm.Provide_Error");
      return Status_Trap;
   end Provide_Error;

   procedure Cancel (Self : in out Vm) is
   begin
      Morrow_C.Vm_Cancel (Self.Ctrl.Handle);
   end Cancel;

end Morrow;
