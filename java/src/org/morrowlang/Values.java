package org.morrowlang;

import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_BOOLEAN;
import static java.lang.foreign.ValueLayout.JAVA_DOUBLE;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;

/** Conversion between {@link MorrowValue} and owned or borrowed {@code morrow_value*} trees. */
final class Values {
    private Values() {}

    // -------------------------------------------------------------------------------------
    // Java -> C
    // -------------------------------------------------------------------------------------

    /** Convert {@code value} into a new owned {@code morrow_value*}. */
    static MemorySegment toNative(MorrowValue value) {
        return switch (value) {
            case MorrowValue.UnitVal u -> nonNull(Native.valueUnit(), "unit");
            case MorrowValue.BoolVal b -> nonNull(Native.valueBool(b.value()), "bool");
            case MorrowValue.IntVal i -> nonNull(Native.valueInt(i.value()), "int");
            case MorrowValue.FloatVal f -> floatValue(f.value());
            case MorrowValue.StringVal s -> stringValue(s.value());
            case MorrowValue.ListVal l -> listValue(l.items());
            case MorrowValue.MapVal m -> mapValue(m.entries());
            case MorrowValue.OptionVal o ->
                    o.value().isPresent()
                            ? variant("Option", "Some", List.of(o.value().get()))
                            : variant("Option", "None", List.of());
            case MorrowValue.ResultVal r -> variant("Result", r.isOk() ? "Ok" : "Err", List.of(r.value()));
            case MorrowValue.RecordVal r -> record(r.typeName(), r.fields());
            case MorrowValue.VariantVal v -> variant(v.typeName(), v.variantName(), v.payload());
        };
    }

    private static MemorySegment nonNull(MemorySegment p, String what) {
        if (Native.isNull(p)) {
            throw new MorrowException(Status.INTERNAL, what + ": allocation failed");
        }
        return p;
    }

    private static MemorySegment floatValue(double v) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            Status.check(Native.valueFloat(v, out), "float");
            return nonNull(out.get(ADDRESS, 0), "float");
        }
    }

    private static MemorySegment stringValue(String s) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            Status.check(Native.valueString(Native.str(arena, s), out), "string");
            return nonNull(out.get(ADDRESS, 0), "string");
        }
    }

    private static MemorySegment listValue(List<MorrowValue> items) {
        MemorySegment list = nonNull(Native.valueListNew(), "list");
        try {
            for (MorrowValue item : items) {
                // list_push consumes the element even when it fails.
                Status.check(Native.valueListPush(list, toNative(item)), "list push");
            }
        } catch (RuntimeException | Error e) {
            Native.valueFree(list);
            throw e;
        }
        return list;
    }

    private static MemorySegment mapValue(Map<MorrowValue.MapKey, MorrowValue> entries) {
        MemorySegment map = nonNull(Native.valueMapNew(), "map");
        try (Arena arena = Arena.ofConfined()) {
            for (Map.Entry<MorrowValue.MapKey, MorrowValue> e : entries.entrySet()) {
                MemorySegment val = toNative(e.getValue());
                // map_insert_* consumes the value even when it fails.
                int status =
                        switch (e.getKey()) {
                            case MorrowValue.IntKey k -> Native.valueMapInsertInt(map, k.value(), val);
                            case MorrowValue.StringKey k ->
                                    Native.valueMapInsertStr(map, strOrFree(arena, k.value(), val), val);
                        };
                Status.check(status, "map insert");
            }
        } catch (RuntimeException | Error e) {
            Native.valueFree(map);
            throw e;
        }
        return map;
    }

    private static MemorySegment strOrFree(Arena arena, String s, MemorySegment owned) {
        try {
            return Native.str(arena, s);
        } catch (RuntimeException e) {
            Native.valueFree(owned);
            throw e;
        }
    }

    /** Convert every value; on failure free the ones already converted. */
    private static List<MemorySegment> convertAll(List<MorrowValue> values) {
        List<MemorySegment> ptrs = new ArrayList<>(values.size());
        try {
            for (MorrowValue v : values) {
                ptrs.add(toNative(v));
            }
        } catch (RuntimeException | Error e) {
            freeAll(ptrs);
            throw e;
        }
        return ptrs;
    }

    static void freeAll(List<MemorySegment> ptrs) {
        for (MemorySegment p : ptrs) {
            Native.valueFree(p);
        }
    }

    /** A C array of the pointers, or NULL when empty. */
    static MemorySegment array(Arena arena, List<MemorySegment> ptrs) {
        if (ptrs.isEmpty()) {
            return MemorySegment.NULL;
        }
        MemorySegment arr = arena.allocate(ADDRESS, ptrs.size());
        for (int i = 0; i < ptrs.size(); i++) {
            arr.setAtIndex(ADDRESS, i, ptrs.get(i));
        }
        return arr;
    }

    private static MemorySegment record(String typeName, List<MorrowValue> fields) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment name = Native.str(arena, typeName);
            List<MemorySegment> ptrs = convertAll(fields);
            MemorySegment out = arena.allocate(ADDRESS);
            // record_new consumes every field, also on failure.
            Status.check(
                    Native.valueRecordNew(name, array(arena, ptrs), ptrs.size(), out), "record " + typeName);
            return nonNull(out.get(ADDRESS, 0), "record");
        }
    }

    private static MemorySegment variant(String typeName, String variantName, List<MorrowValue> payload) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment type = Native.str(arena, typeName);
            MemorySegment name = Native.str(arena, variantName);
            List<MemorySegment> ptrs = convertAll(payload);
            MemorySegment out = arena.allocate(ADDRESS);
            // variant_new consumes every payload value, also on failure.
            Status.check(
                    Native.valueVariantNew(type, name, array(arena, ptrs), ptrs.size(), out),
                    "variant " + typeName + "::" + variantName);
            return nonNull(out.get(ADDRESS, 0), "variant");
        }
    }

    /** Owned C copies of call arguments; free them once the call has borrowed them. */
    static List<MemorySegment> args(List<MorrowValue> args) {
        return convertAll(args);
    }

    // -------------------------------------------------------------------------------------
    // C -> Java
    // -------------------------------------------------------------------------------------

    /** Copy the borrowed value at {@code ptr} into Java. */
    static MorrowValue fromNative(MemorySegment ptr) {
        if (Native.isNull(ptr)) {
            throw new MorrowException(Status.INTERNAL, "null value");
        }
        try (Arena arena = Arena.ofConfined()) {
            return fromNative(arena, ptr);
        }
    }

    private static MorrowValue fromNative(Arena arena, MemorySegment ptr) {
        int kind = Native.valueKind(ptr);
        switch (kind) {
            case Native.VAL_UNIT:
                return MorrowValue.UNIT;
            case Native.VAL_BOOL: {
                MemorySegment out = arena.allocate(JAVA_BOOLEAN);
                Status.check(Native.valueAsBool(ptr, out), "as bool");
                return new MorrowValue.BoolVal(out.get(JAVA_BOOLEAN, 0));
            }
            case Native.VAL_INT: {
                MemorySegment out = arena.allocate(JAVA_LONG);
                Status.check(Native.valueAsInt(ptr, out), "as int");
                return new MorrowValue.IntVal(out.get(JAVA_LONG, 0));
            }
            case Native.VAL_FLOAT: {
                MemorySegment out = arena.allocate(JAVA_DOUBLE);
                Status.check(Native.valueAsFloat(ptr, out), "as float");
                return new MorrowValue.FloatVal(out.get(JAVA_DOUBLE, 0));
            }
            case Native.VAL_STRING:
                return new MorrowValue.StringVal(text(arena, ptr, Kind.STR));
            case Native.VAL_LIST: {
                long len = Native.valueLen(ptr);
                List<MorrowValue> items = new ArrayList<>(checkedSize(len));
                for (long i = 0; i < len; i++) {
                    items.add(fromNative(arena, Native.valueListGet(ptr, i)));
                }
                return new MorrowValue.ListVal(items);
            }
            case Native.VAL_MAP:
                return map(arena, ptr);
            case Native.VAL_RECORD:
            case Native.VAL_VARIANT: {
                long len = Native.valueLen(ptr);
                List<MorrowValue> fields = new ArrayList<>(checkedSize(len));
                for (long i = 0; i < len; i++) {
                    fields.add(fromNative(arena, Native.valueFieldGet(ptr, i)));
                }
                String typeName = text(arena, ptr, Kind.TYPE_NAME);
                if (kind == Native.VAL_RECORD) {
                    return new MorrowValue.RecordVal(typeName, fields);
                }
                String variantName = text(arena, ptr, Kind.VARIANT_NAME);
                return builtinOrVariant(typeName, variantName, fields);
            }
            default:
                throw new MorrowException(Status.INTERNAL, "unknown value kind " + kind);
        }
    }

    private static MorrowValue builtinOrVariant(String typeName, String variantName, List<MorrowValue> fields) {
        if (typeName.equals("Option")) {
            if (variantName.equals("Some") && fields.size() == 1) {
                return new MorrowValue.OptionVal(Optional.of(fields.get(0)));
            }
            if (variantName.equals("None") && fields.isEmpty()) {
                return new MorrowValue.OptionVal(Optional.empty());
            }
        } else if (typeName.equals("Result") && fields.size() == 1) {
            if (variantName.equals("Ok")) {
                return new MorrowValue.ResultVal(true, fields.get(0));
            }
            if (variantName.equals("Err")) {
                return new MorrowValue.ResultVal(false, fields.get(0));
            }
        }
        return new MorrowValue.VariantVal(typeName, variantName, fields);
    }

    private static MorrowValue map(Arena arena, MemorySegment ptr) {
        long len = Native.valueLen(ptr);
        Map<MorrowValue.MapKey, MorrowValue> entries = new LinkedHashMap<>();
        MemorySegment keyKind = arena.allocate(JAVA_INT);
        MemorySegment intKey = arena.allocate(JAVA_LONG);
        MemorySegment strKey = arena.allocate(Native.MORROW_STR);
        MemorySegment val = arena.allocate(ADDRESS);
        for (long i = 0; i < len; i++) {
            Status.check(Native.valueMapEntry(ptr, i, keyKind, intKey, strKey, val), "map entry");
            MorrowValue.MapKey key =
                    keyKind.get(JAVA_INT, 0) == Native.VAL_STRING
                            ? new MorrowValue.StringKey(Native.string(strKey))
                            : new MorrowValue.IntKey(intKey.get(JAVA_LONG, 0));
            entries.put(key, fromNative(arena, val.get(ADDRESS, 0)));
        }
        return new MorrowValue.MapVal(entries);
    }

    private enum Kind {
        STR,
        TYPE_NAME,
        VARIANT_NAME
    }

    private static String text(Arena arena, MemorySegment ptr, Kind which) {
        MemorySegment out = arena.allocate(Native.MORROW_STR);
        int status =
                switch (which) {
                    case STR -> Native.valueAsStr(ptr, out);
                    case TYPE_NAME -> Native.valueTypeName(ptr, out);
                    case VARIANT_NAME -> Native.valueVariantName(ptr, out);
                };
        Status.check(status, which.name().toLowerCase(java.util.Locale.ROOT));
        return Native.string(out);
    }

    private static int checkedSize(long len) {
        if (len < 0 || len > Integer.MAX_VALUE - 8) {
            throw new MorrowException(Status.INTERNAL, "value too large for a Java collection: " + len);
        }
        return (int) len;
    }

    /** Copy an owned value into Java and free it. */
    static MorrowValue take(MemorySegment ptr) {
        try {
            return fromNative(ptr);
        } finally {
            if (!Native.isNull(ptr)) {
                Native.valueFree(ptr);
            }
        }
    }

    static String canonical(MorrowValue value) {
        MemorySegment ptr = toNative(value);
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment buf = arena.allocate(ADDRESS);
            Status.check(Native.valueFormatCanonical(ptr, buf), "format canonical");
            return new String(Native.takeBuffer(buf.get(ADDRESS, 0)), StandardCharsets.UTF_8);
        } finally {
            Native.valueFree(ptr);
        }
    }

    // -------------------------------------------------------------------------------------
    // Traps
    // -------------------------------------------------------------------------------------

    /** Copy an owned {@code morrow_trap*} into a {@link TrapException} and free it. */
    static TrapException takeTrap(MemorySegment trap) {
        try (Arena arena = Arena.ofConfined()) {
            TrapKind kind = TrapKind.fromCode(Native.trapKind(trap));
            String message = Native.string(Native.trapMessage(arena, trap));
            String json = Native.string(Native.trapJson(arena, trap));
            MemorySegment stats = Native.trapStats(arena, trap);
            return new TrapException(kind, message, json, stats.get(JAVA_LONG, 0), stats.get(JAVA_LONG, 8));
        } finally {
            Native.trapFree(trap);
        }
    }
}
