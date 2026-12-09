package org.morrowlang;

/** {@code morrow_status}: the result code of every fallible C ABI call. */
public enum Status {
    OK(0),
    INVALID_ARG(1),
    COMPILE(2),
    LINK(3),
    TRAP(4),
    TYPE(5),
    NOT_FOUND(6),
    REENTRANT(7),
    BAD_BYTECODE(8),
    UTF8(9),
    NON_FINITE(10),
    BAD_STATE(11),
    CHECKPOINT(12),
    INTERNAL(255);

    private final int code;

    Status(int code) {
        this.code = code;
    }

    /** The numeric C value. */
    public int code() {
        return code;
    }

    /** The status for a C value; unknown values map to {@link #INTERNAL}. */
    public static Status fromCode(int code) {
        for (Status s : values()) {
            if (s.code == code) {
                return s;
            }
        }
        return INTERNAL;
    }

    static void check(int code, String context) {
        if (code != OK.code) {
            Status s = fromCode(code);
            throw new MorrowException(s, context + ": " + s.name().toLowerCase(java.util.Locale.ROOT));
        }
    }
}
