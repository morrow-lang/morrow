using System;
using System.Collections.Generic;

namespace Morrow;

internal static unsafe class NativeValues
{
    internal static OwnedHandle Write(MorrowValue value)
    {
        switch (value.Kind)
        {
            case MorrowValueKind.Unit:
                return Wrap(Native.morrow_value_unit());
            case MorrowValueKind.Bool:
                return Wrap(Native.morrow_value_bool(value.AsBool() ? (byte)1 : (byte)0));
            case MorrowValueKind.Int:
                return Wrap(Native.morrow_value_int(value.AsInt()));
            case MorrowValueKind.Float:
                return Wrap(Native.morrow_value_float(value.AsFloat(), out var floating), floating);
            case MorrowValueKind.String:
                var bytes = Native.Encode(value.AsString());
                fixed (byte* pointer = bytes)
                    return Wrap(Native.morrow_value_string(new Native.Slice(pointer, bytes.Length),
                        out var text), text);
            case MorrowValueKind.List:
                return WriteList(value.AsList());
            case MorrowValueKind.Map:
                return WriteMap(value.AsMap());
            case MorrowValueKind.Record:
            case MorrowValueKind.Variant:
                return WriteFields(value);
            default:
                throw new InvalidOperationException($"Unknown Morrow value kind {value.Kind}.");
        }
    }

    private static OwnedHandle Wrap(IntPtr pointer) =>
        Outputs.Require(new OwnedHandle(pointer, Native.morrow_value_free));

    private static OwnedHandle Wrap(MorrowStatus status, IntPtr pointer)
    {
        var result = new OwnedHandle(pointer, Native.morrow_value_free);
        try
        {
            MorrowException.Check(status);
            return Outputs.Require(result);
        }
        catch
        {
            result.Dispose();
            throw;
        }
    }

    private static OwnedHandle WriteList(IReadOnlyList<MorrowValue> values)
    {
        var list = Wrap(Native.morrow_value_list_new());
        try
        {
            foreach (var value in values)
            {
                using var item = Write(value);
                var status = Native.morrow_value_list_push(list.RequiredPointer, item.RequiredPointer);
                item.SetHandleAsInvalid();
                MorrowException.Check(status);
            }
            return list;
        }
        catch
        {
            list.Dispose();
            throw;
        }
    }

    private static OwnedHandle WriteMap(IReadOnlyDictionary<MorrowMapKey, MorrowValue> entries)
    {
        var map = Wrap(Native.morrow_value_map_new());
        try
        {
            foreach (var entry in entries)
            {
                using var item = Write(entry.Value);
                MorrowStatus status;
                if (entry.Key.Kind == MorrowValueKind.Int)
                {
                    status = Native.morrow_value_map_insert_int(map.RequiredPointer, entry.Key.AsInt(),
                        item.RequiredPointer);
                }
                else
                {
                    var bytes = Native.Encode(entry.Key.AsString());
                    fixed (byte* key = bytes)
                        status = Native.morrow_value_map_insert_str(map.RequiredPointer,
                            new Native.Slice(key, bytes.Length), item.RequiredPointer);
                }
                item.SetHandleAsInvalid();
                MorrowException.Check(status);
            }
            return map;
        }
        catch
        {
            map.Dispose();
            throw;
        }
    }

    private static OwnedHandle WriteFields(MorrowValue value)
    {
        var type = Native.Encode(value.TypeName);
        var variant = value.Kind == MorrowValueKind.Variant ? Native.Encode(value.VariantName) : null;
        using var fields = new NativeArguments(value.Fields);
        fixed (byte* typeName = type)
        fixed (byte* variantName = variant)
        fixed (IntPtr* pointers = fields.Pointers)
        {
            var name = new Native.Slice(typeName, type.Length);
            var count = (nuint)fields.Pointers.Length;
            IntPtr result;
            var status = variant is null
                ? Native.morrow_value_record_new(name, pointers, count, out result)
                : Native.morrow_value_variant_new(name, new Native.Slice(variantName, variant.Length),
                    pointers, count, out result);
            // These constructors consume every field, including on an error status.
            fields.Transfer();
            return Wrap(status, result);
        }
    }

    internal static MorrowValue Read(IntPtr pointer)
    {
        if (pointer == IntPtr.Zero)
            throw new MorrowException(MorrowStatus.Internal, "Morrow returned an empty value.");

        switch (Native.morrow_value_kind_get(pointer))
        {
            case MorrowValueKind.Unit:
                return MorrowValue.Unit;
            case MorrowValueKind.Bool:
                MorrowException.Check(Native.morrow_value_as_bool(pointer, out var boolean));
                return MorrowValue.Bool(boolean != 0);
            case MorrowValueKind.Int:
                MorrowException.Check(Native.morrow_value_as_int(pointer, out var integer));
                return MorrowValue.Int(integer);
            case MorrowValueKind.Float:
                MorrowException.Check(Native.morrow_value_as_float(pointer, out var floating));
                return MorrowValue.Float(floating);
            case MorrowValueKind.String:
                MorrowException.Check(Native.morrow_value_as_str(pointer, out var text));
                return MorrowValue.String(text.Text);
            case MorrowValueKind.List:
                return MorrowValue.List(ReadItems(pointer, list: true));
            case MorrowValueKind.Map:
                return ReadMap(pointer);
            case MorrowValueKind.Record:
                MorrowException.Check(Native.morrow_value_type_name(pointer, out var recordType));
                return MorrowValue.Record(recordType.Text, ReadItems(pointer, list: false));
            case MorrowValueKind.Variant:
                MorrowException.Check(Native.morrow_value_type_name(pointer, out var enumType));
                MorrowException.Check(Native.morrow_value_variant_name(pointer, out var variant));
                return MorrowValue.Variant(enumType.Text, variant.Text, ReadItems(pointer, list: false));
            default:
                throw new MorrowException(MorrowStatus.Internal, "Morrow returned an unknown value kind.");
        }
    }

    private static MorrowValue[] ReadItems(IntPtr pointer, bool list)
    {
        var values = new MorrowValue[checked((int)Native.morrow_value_len(pointer))];
        for (int i = 0; i < values.Length; i++)
        {
            var child = list
                ? Native.morrow_value_list_get(pointer, (nuint)i)
                : Native.morrow_value_field_get(pointer, (nuint)i);
            values[i] = Read(child);
        }
        return values;
    }

    private static MorrowValue ReadMap(IntPtr pointer)
    {
        var entries = new KeyValuePair<MorrowMapKey, MorrowValue>[checked((int)Native.morrow_value_len(pointer))];
        for (int i = 0; i < entries.Length; i++)
        {
            MorrowException.Check(Native.morrow_value_map_entry(pointer, (nuint)i,
                out var kind, out var number, out var text, out var child));
            var key = kind == MorrowValueKind.Int ? new MorrowMapKey(number) : new MorrowMapKey(text.Text);
            entries[i] = new KeyValuePair<MorrowMapKey, MorrowValue>(key, Read(child));
        }
        return MorrowValue.Map(entries);
    }
}

internal sealed class NativeArguments : IDisposable
{
    private readonly OwnedHandle?[] owners;
    internal IntPtr[] Pointers { get; }

    internal NativeArguments(IReadOnlyList<MorrowValue> arguments)
    {
        owners = new OwnedHandle[arguments.Count];
        Pointers = new IntPtr[owners.Length];
        try
        {
            for (int i = 0; i < owners.Length; i++)
            {
                var value = NativeValues.Write(arguments[i]);
                owners[i] = value;
                Pointers[i] = value.RequiredPointer;
            }
        }
        catch
        {
            Dispose();
            throw;
        }
    }

    internal void Transfer()
    {
        foreach (var owner in owners)
            owner!.SetHandleAsInvalid();
    }

    public void Dispose()
    {
        foreach (var owner in owners)
            owner?.Dispose();
    }
}
