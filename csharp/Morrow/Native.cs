using System;
using System.Runtime.InteropServices;
using System.Text;
#if NET8_0_OR_GREATER
using System.Reflection;
#endif

namespace Morrow;

internal static unsafe class Native
{
    private const string Library = "morrow_ffi";
    private static readonly UTF8Encoding Utf8 = new(false, true);

#if NET8_0_OR_GREATER
    static Native() => NativeLibrary.SetDllImportResolver(typeof(Native).Assembly, Resolve);

    private static IntPtr Resolve(string name, Assembly assembly, DllImportSearchPath? searchPath)
    {
        if (name != Library)
            return IntPtr.Zero;

        var overridePath = Environment.GetEnvironmentVariable("MORROW_LIB");
        if (!string.IsNullOrEmpty(overridePath))
            return NativeLibrary.Load(overridePath, assembly, searchPath);

        var fileName = OperatingSystem.IsWindows() ? "morrow_ffi.dll" :
            OperatingSystem.IsMacOS() ? "libmorrow_ffi.dylib" : "libmorrow_ffi.so";
        return NativeLibrary.TryLoad(fileName, assembly, searchPath, out var library)
            ? library : IntPtr.Zero;
    }
#endif

    [StructLayout(LayoutKind.Sequential)]
    internal readonly struct Slice
    {
        internal readonly byte* Pointer;
        internal readonly nuint Length;

        internal Slice(byte* pointer, int length)
        {
            Pointer = pointer;
            Length = checked((nuint)length);
        }

        internal ReadOnlySpan<byte> Bytes => new(Pointer, checked((int)Length));
        internal string Text => Utf8.GetString(Bytes);
    }

    internal static byte[] Encode(string value) => Utf8.GetBytes(value);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern uint morrow_abi_version();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_sources_new();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_sources_add(IntPtr sources, Slice name, Slice text);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_sources_free(IntPtr sources);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_compile(IntPtr sources, Slice root, out IntPtr program, out IntPtr diagnostics);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_program_load(byte* bytes, nuint length, out IntPtr program);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_program_encode(IntPtr program, out IntPtr buffer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_program_schema_json(IntPtr program, out IntPtr buffer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_program_reaches_json(IntPtr program, Slice export, out IntPtr buffer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_program_free(IntPtr program);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern Slice morrow_diagnostics_json(IntPtr diagnostics);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_diagnostics_free(IntPtr diagnostics);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern Slice morrow_buffer_bytes(IntPtr buffer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_buffer_free(IntPtr buffer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_replay_json(IntPtr program, Slice transcript, out IntPtr report);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_program_verify_contract_json(IntPtr program, Slice contract);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern Slice morrow_last_error();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_linker_new();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_linker_defer(IntPtr linker, Slice name);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_linker_instantiate(IntPtr linker, IntPtr program, out IntPtr instance);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_linker_free(IntPtr linker);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_instance_free(IntPtr instance);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_vm_new();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_vm_free(IntPtr vm);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_vm_set_recording(IntPtr vm, byte enabled);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_vm_take_transcript_json(IntPtr vm, out IntPtr json);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_vm_start(IntPtr vm, IntPtr instance, Slice export, IntPtr* args, nuint count, in MorrowLimits limits, out IntPtr trap);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_vm_resume(IntPtr vm, ulong sliceFuel, out StepKind kind, out IntPtr result, out IntPtr trap, out MorrowStats stats);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_vm_pending_call(IntPtr vm, out Slice name, out IntPtr* args, out nuint count);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_vm_provide(IntPtr vm, IntPtr reply, ulong hostFuel);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_vm_provide_error(IntPtr vm, Slice message);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_vm_cancel(IntPtr vm);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowTrapKind morrow_trap_kind_get(IntPtr trap);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern Slice morrow_trap_message(IntPtr trap);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStats morrow_trap_stats(IntPtr trap);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_trap_free(IntPtr trap);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_value_unit();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_value_bool(byte value);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_value_int(long value);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_float(double value, out IntPtr result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_string(Slice value, out IntPtr result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_value_list_new();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_list_push(IntPtr list, IntPtr item);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_value_map_new();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_map_insert_int(IntPtr map, long key, IntPtr value);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_map_insert_str(IntPtr map, Slice key, IntPtr value);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_record_new(Slice type, IntPtr* fields, nuint count, out IntPtr result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_variant_new(Slice type, Slice variant, IntPtr* fields, nuint count, out IntPtr result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowValueKind morrow_value_kind_get(IntPtr value);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_as_bool(IntPtr value, out byte result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_as_int(IntPtr value, out long result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_as_float(IntPtr value, out double result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_as_str(IntPtr value, out Slice result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern nuint morrow_value_len(IntPtr value);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_value_list_get(IntPtr value, nuint index);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr morrow_value_field_get(IntPtr value, nuint index);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_map_entry(IntPtr value, nuint index, out MorrowValueKind keyKind, out long intKey, out Slice strKey, out IntPtr item);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_type_name(IntPtr value, out Slice result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern MorrowStatus morrow_value_variant_name(IntPtr value, out Slice result);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void morrow_value_free(IntPtr value);
}
