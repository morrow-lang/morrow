using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.Globalization;
using System.Linq;
using System.Text;

namespace Morrow;

public enum MorrowValueKind
{
    Unit = 0,
    Bool = 1,
    Int = 2,
    Float = 3,
    String = 4,
    List = 5,
    Map = 6,
    Record = 7,
    Variant = 8,
}

/// <summary>An Int or String key for a Morrow map.</summary>
public readonly struct MorrowMapKey : IEquatable<MorrowMapKey>
{
    private readonly long integer;
    private readonly string? text;

    public MorrowMapKey(long value) { integer = value; text = null; }
    public MorrowMapKey(string value) { integer = 0; text = value ?? throw new ArgumentNullException(nameof(value)); }

    public MorrowValueKind Kind => text is null ? MorrowValueKind.Int : MorrowValueKind.String;
    public long AsInt() => text is null ? integer : throw new InvalidOperationException("The key is a String.");
    public string AsString() => text ?? throw new InvalidOperationException("The key is an Int.");

    public static implicit operator MorrowMapKey(long value) => new(value);
    public static implicit operator MorrowMapKey(string value) => new(value);
    public bool Equals(MorrowMapKey other) => integer == other.integer && text == other.text;
    public override bool Equals(object? obj) => obj is MorrowMapKey other && Equals(other);
    public override int GetHashCode() => HashCode.Combine(integer, text);
    public static bool operator ==(MorrowMapKey left, MorrowMapKey right) => left.Equals(right);
    public static bool operator !=(MorrowMapKey left, MorrowMapKey right) => !left.Equals(right);
    public override string ToString() => text is null
        ? integer.ToString(CultureInfo.InvariantCulture) : MorrowValue.Quote(text);
}

/// <summary>An immutable value copied across the Morrow host boundary.</summary>
public readonly struct MorrowValue : IEquatable<MorrowValue>
{
    private readonly object? data;
    private readonly string? typeName;
    private readonly string? variantName;

    public MorrowValueKind Kind { get; }
    public static MorrowValue Unit => default;
    public static MorrowValue None => Variant("Option", "None");

    private MorrowValue(MorrowValueKind kind, object data, string? typeName = null, string? variantName = null)
    {
        Kind = kind;
        this.data = data;
        this.typeName = typeName;
        this.variantName = variantName;
    }

    public static MorrowValue Bool(bool value) => new(MorrowValueKind.Bool, value);
    public static MorrowValue Int(long value) => new(MorrowValueKind.Int, value);

    public static MorrowValue Float(double value)
    {
        if (double.IsInfinity(value) || double.IsNaN(value))
            throw new ArgumentOutOfRangeException(nameof(value), "Morrow requires finite floats.");

        return new MorrowValue(MorrowValueKind.Float, value == 0 ? 0.0 : value);
    }

    public static MorrowValue String(string value) =>
        new(MorrowValueKind.String, value ?? throw new ArgumentNullException(nameof(value)));

    public static MorrowValue List(IEnumerable<MorrowValue> values) =>
        new(MorrowValueKind.List, Array.AsReadOnly(values.ToArray()));

    public static MorrowValue Map(IEnumerable<KeyValuePair<MorrowMapKey, MorrowValue>> entries)
    {
        if (entries is null)
            throw new ArgumentNullException(nameof(entries));

        var map = new Dictionary<MorrowMapKey, MorrowValue>();
        MorrowValueKind? keyKind = null;
        foreach (var entry in entries)
        {
            keyKind ??= entry.Key.Kind;
            if (entry.Key.Kind != keyKind)
                throw new ArgumentException("All keys in a Morrow map must have the same kind.", nameof(entries));

            map.Add(entry.Key, entry.Value);
        }
        return new MorrowValue(MorrowValueKind.Map, new ReadOnlyDictionary<MorrowMapKey, MorrowValue>(map));
    }

    public static MorrowValue Record(string typeName, params MorrowValue[] fields) =>
        new(MorrowValueKind.Record, Array.AsReadOnly(fields.ToArray()),
            typeName ?? throw new ArgumentNullException(nameof(typeName)));

    public static MorrowValue Variant(string typeName, string variantName, params MorrowValue[] payload) =>
        new(MorrowValueKind.Variant, Array.AsReadOnly(payload.ToArray()),
            typeName ?? throw new ArgumentNullException(nameof(typeName)),
            variantName ?? throw new ArgumentNullException(nameof(variantName)));

    public static MorrowValue Some(MorrowValue value) => Variant("Option", "Some", value);
    public static MorrowValue Ok(MorrowValue value) => Variant("Result", "Ok", value);
    public static MorrowValue Err(MorrowValue value) => Variant("Result", "Err", value);

    public static implicit operator MorrowValue(bool value) => Bool(value);
    public static implicit operator MorrowValue(long value) => Int(value);
    public static implicit operator MorrowValue(double value) => Float(value);
    public static implicit operator MorrowValue(string value) => String(value);

    public bool AsBool() => As<bool>(MorrowValueKind.Bool);
    public long AsInt() => As<long>(MorrowValueKind.Int);
    public double AsFloat() => As<double>(MorrowValueKind.Float);
    public string AsString() => As<string>(MorrowValueKind.String);
    public IReadOnlyList<MorrowValue> AsList() => As<IReadOnlyList<MorrowValue>>(MorrowValueKind.List);
    public IReadOnlyDictionary<MorrowMapKey, MorrowValue> AsMap() =>
        As<IReadOnlyDictionary<MorrowMapKey, MorrowValue>>(MorrowValueKind.Map);
    public string TypeName => typeName ?? throw new InvalidOperationException("Only records and variants have a type name.");
    public string VariantName => variantName ?? throw new InvalidOperationException("Only variants have a variant name.");
    public IReadOnlyList<MorrowValue> Fields => typeName is not null
        ? (IReadOnlyList<MorrowValue>)data! : throw new InvalidOperationException("Only records and variants have fields.");

    private T As<T>(MorrowValueKind kind) => Kind == kind ? (T)data! :
        throw new InvalidOperationException($"Expected {kind}, got {Kind}.");

    public bool Equals(MorrowValue other)
    {
        if (Kind != other.Kind || typeName != other.typeName || variantName != other.variantName)
            return false;

        return Kind switch
        {
            MorrowValueKind.List => AsList().SequenceEqual(other.AsList()),
            MorrowValueKind.Record or MorrowValueKind.Variant => Fields.SequenceEqual(other.Fields),
            MorrowValueKind.Map => MapsEqual(AsMap(), other.AsMap()),
            _ => Equals(data, other.data),
        };
    }

    private static bool MapsEqual(IReadOnlyDictionary<MorrowMapKey, MorrowValue> left,
        IReadOnlyDictionary<MorrowMapKey, MorrowValue> right)
    {
        if (left.Count != right.Count)
            return false;

        foreach (var entry in left)
        {
            if (!right.TryGetValue(entry.Key, out var value) || entry.Value != value)
                return false;
        }
        return true;
    }

    public override bool Equals(object? obj) => obj is MorrowValue other && Equals(other);
    public static bool operator ==(MorrowValue left, MorrowValue right) => left.Equals(right);
    public static bool operator !=(MorrowValue left, MorrowValue right) => !left.Equals(right);

    public override int GetHashCode()
    {
        var hash = new HashCode();
        hash.Add(Kind);
        switch (Kind)
        {
            case MorrowValueKind.List:
                foreach (var value in AsList())
                    hash.Add(value);
                break;
            case MorrowValueKind.Record:
            case MorrowValueKind.Variant:
                hash.Add(typeName);
                hash.Add(variantName);
                foreach (var value in Fields)
                    hash.Add(value);
                break;
            case MorrowValueKind.Map:
                int entries = 0;
                foreach (var entry in AsMap())
                    entries ^= HashCode.Combine(entry.Key, entry.Value);
                hash.Add(AsMap().Count);
                hash.Add(entries);
                break;
            default:
                hash.Add(data);
                break;
        }
        return hash.ToHashCode();
    }

    public override string ToString() => Kind switch
    {
        MorrowValueKind.Unit => "()",
        MorrowValueKind.Bool => AsBool() ? "true" : "false",
        MorrowValueKind.Int => AsInt().ToString(CultureInfo.InvariantCulture),
        MorrowValueKind.Float => AsFloat().ToString("R", CultureInfo.InvariantCulture),
        MorrowValueKind.String => Quote(AsString()),
        MorrowValueKind.List => $"[{string.Join(", ", AsList())}]",
        MorrowValueKind.Map => $"{{{string.Join(", ", AsMap().Select(entry => $"{entry.Key}: {entry.Value}"))}}}",
        MorrowValueKind.Record => $"{TypeName}({string.Join(", ", Fields)})",
        MorrowValueKind.Variant => Fields.Count == 0 ? VariantLabel() :
            $"{VariantLabel()}({string.Join(", ", Fields)})",
        _ => throw new InvalidOperationException($"Unknown Morrow value kind {Kind}."),
    };

    private string VariantLabel() => TypeName is "Option" or "Result" ? VariantName : $"{TypeName}::{VariantName}";

    internal static string Quote(string text)
    {
        var result = new StringBuilder().Append('"');
        foreach (var character in text)
        {
            result.Append(character switch
            {
                '"' => "\\\"",
                '\\' => "\\\\",
                '\n' => "\\n",
                '\r' => "\\r",
                '\t' => "\\t",
                _ when char.IsControl(character) => $"\\u{(int)character:x4}",
                _ => character.ToString(),
            });
        }
        return result.Append('"').ToString();
    }
}
