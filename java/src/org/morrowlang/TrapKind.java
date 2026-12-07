package org.morrowlang;

/** {@code morrow_trap_kind}: why a run trapped. */
public enum TrapKind {
    NONE(0),
    OUT_OF_FUEL(1),
    OUT_OF_MEMORY(2),
    CALL_DEPTH_EXCEEDED(3),
    INTEGER_OVERFLOW(4),
    DIVISION_BY_ZERO(5),
    FLOAT_NOT_FINITE(6),
    INDEX_OUT_OF_BOUNDS(7),
    KEY_NOT_FOUND(8),
    HOST_ERROR(9),
    HOST_TYPE_MISMATCH(10),
    BAD_BYTECODE(11),
    ASSERTION_FAILED(12);

    private final int code;

    TrapKind(int code) {
        this.code = code;
    }

    /** The numeric C value. */
    public int code() {
        return code;
    }

    /** The kind for a C value; unknown values map to {@link #NONE}. */
    public static TrapKind fromCode(int code) {
        for (TrapKind k : values()) {
            if (k.code == code) {
                return k;
            }
        }
        return NONE;
    }
}
