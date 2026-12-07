package org.morrowlang;

import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;

/**
 * A Morrow value copied into Java. The hierarchy is sealed, so a {@code switch} in Java or a
 * {@code when} in Kotlin over it is exhaustive.
 *
 * <pre>{@code
 * String describe(MorrowValue v) {
 *     return switch (v) {
 *         case MorrowValue.UnitVal u -> "()";
 *         case MorrowValue.BoolVal b -> Boolean.toString(b.value());
 *         case MorrowValue.IntVal i -> Long.toString(i.value());
 *         case MorrowValue.FloatVal f -> Double.toString(f.value());
 *         case MorrowValue.StringVal s -> s.value();
 *         case MorrowValue.ListVal l -> l.items().size() + " items";
 *         case MorrowValue.MapVal m -> m.entries().size() + " entries";
 *         case MorrowValue.OptionVal o -> o.value().isPresent() ? "Some" : "None";
 *         case MorrowValue.ResultVal r -> r.isOk() ? "Ok" : "Err";
 *         case MorrowValue.RecordVal r -> r.typeName();
 *         case MorrowValue.VariantVal e -> e.typeName() + "::" + e.variantName();
 *     };
 * }
 * }</pre>
 *
 * <p>The built-in {@code Option<T>} and {@code Result<T, E>} enums map to {@link OptionVal}
 * and {@link ResultVal}; every other enum maps to {@link VariantVal}. {@link UnitVal} and
 * {@code OptionVal(Optional.empty())} never collide.
 */
public sealed interface MorrowValue {

    /** The single {@code Unit} value. */
    UnitVal UNIT = new UnitVal();

    /** {@code Unit}. Every instance equals {@link MorrowValue#UNIT}. */
    record UnitVal() implements MorrowValue {}

    /** {@code Bool}. */
    record BoolVal(boolean value) implements MorrowValue {}

    /** {@code Int}: a signed 64-bit integer. */
    record IntVal(long value) implements MorrowValue {}

    /** {@code Float}: always finite. */
    record FloatVal(double value) implements MorrowValue {
        public FloatVal {
            if (!Double.isFinite(value)) {
                throw new IllegalArgumentException("Morrow Float must be finite, got " + value);
            }
        }
    }

    /** {@code String}: valid Unicode text. */
    record StringVal(String value) implements MorrowValue {
        public StringVal {
            Objects.requireNonNull(value, "value");
        }
    }

    /** {@code List<T>}. The list is an immutable copy. */
    record ListVal(List<MorrowValue> items) implements MorrowValue {
        public ListVal {
            items = List.copyOf(items);
        }
    }

    /**
     * {@code Map<K, V>} with all-{@code Int} or all-{@code String} keys. The map is an
     * immutable copy that keeps the given iteration order; maps read from Morrow iterate in
     * key order.
     */
    record MapVal(Map<MapKey, MorrowValue> entries) implements MorrowValue {
        public MapVal {
            LinkedHashMap<MapKey, MorrowValue> copy = new LinkedHashMap<>();
            Class<?> keyKind = null;
            for (Map.Entry<MapKey, MorrowValue> e : entries.entrySet()) {
                MapKey k = Objects.requireNonNull(e.getKey(), "map key");
                if (keyKind == null) {
                    keyKind = k.getClass();
                } else if (keyKind != k.getClass()) {
                    throw new IllegalArgumentException("Morrow map keys must all be Int or all be String");
                }
                copy.put(k, Objects.requireNonNull(e.getValue(), "map value"));
            }
            entries = Collections.unmodifiableMap(copy);
        }
    }

    /** The built-in {@code Option<T>}: {@code Some(value)} or {@code None}. */
    record OptionVal(Optional<MorrowValue> value) implements MorrowValue {
        public OptionVal {
            Objects.requireNonNull(value, "value");
        }
    }

    /** The built-in {@code Result<T, E>}: {@code Ok(value)} when {@code isOk}, else {@code Err(value)}. */
    record ResultVal(boolean isOk, MorrowValue value) implements MorrowValue {
        public ResultVal {
            Objects.requireNonNull(value, "value");
        }
    }

    /**
     * A record. {@code typeName} is {@code "Point"} for a type in the root module or {@code
     * "module.Point"} otherwise. {@code fields} are in declaration order.
     */
    record RecordVal(String typeName, List<MorrowValue> fields) implements MorrowValue {
        public RecordVal {
            Objects.requireNonNull(typeName, "typeName");
            fields = List.copyOf(fields);
        }
    }

    /** A user enum variant, for example {@code Shape::Circle(1.5)}. */
    record VariantVal(String typeName, String variantName, List<MorrowValue> payload) implements MorrowValue {
        public VariantVal {
            Objects.requireNonNull(typeName, "typeName");
            Objects.requireNonNull(variantName, "variantName");
            payload = List.copyOf(payload);
        }
    }

    /** A map key: {@link IntKey} or {@link StringKey}. */
    sealed interface MapKey {
        static MapKey of(long key) {
            return new IntKey(key);
        }

        static MapKey of(String key) {
            return new StringKey(key);
        }
    }

    /** An {@code Int} map key. */
    record IntKey(long value) implements MapKey {}

    /** A {@code String} map key. */
    record StringKey(String value) implements MapKey {
        public StringKey {
            Objects.requireNonNull(value, "value");
        }
    }

    // -------------------------------------------------------------------------------------
    // Factories
    // -------------------------------------------------------------------------------------

    static MorrowValue unit() {
        return UNIT;
    }

    static BoolVal of(boolean value) {
        return new BoolVal(value);
    }

    static IntVal of(long value) {
        return new IntVal(value);
    }

    static FloatVal of(double value) {
        return new FloatVal(value);
    }

    static StringVal of(String value) {
        return new StringVal(value);
    }

    static ListVal list(MorrowValue... items) {
        return new ListVal(Arrays.asList(items));
    }

    static ListVal list(List<? extends MorrowValue> items) {
        return new ListVal(List.copyOf(items));
    }

    static MapVal map(Map<MapKey, ? extends MorrowValue> entries) {
        return new MapVal(Collections.unmodifiableMap(entries));
    }

    static OptionVal some(MorrowValue value) {
        return new OptionVal(Optional.of(value));
    }

    static OptionVal none() {
        return new OptionVal(Optional.empty());
    }

    static ResultVal ok(MorrowValue value) {
        return new ResultVal(true, value);
    }

    static ResultVal err(MorrowValue value) {
        return new ResultVal(false, value);
    }

    static RecordVal record(String typeName, MorrowValue... fields) {
        return new RecordVal(typeName, Arrays.asList(fields));
    }

    static VariantVal variant(String typeName, String variantName, MorrowValue... payload) {
        return new VariantVal(typeName, variantName, Arrays.asList(payload));
    }
}
