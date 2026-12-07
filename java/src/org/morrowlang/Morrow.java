package org.morrowlang;

import java.nio.file.Path;
import java.util.Objects;

/** Library-wide entry points: library loading, the ABI version, and canonical formatting. */
public final class Morrow {
    private Morrow() {}

    /** The C ABI version this binding was written against. */
    public static final int ABI_VERSION = 1;

    /** A slice size that runs until the run finishes or calls the host ({@code UINT64_MAX}). */
    public static final long UNLIMITED_SLICE = -1L;

    private static final Object LOCK = new Object();
    private static Path requested;
    private static boolean frozen;

    /**
     * Use the shared library at {@code path}. Call before any other Morrow API; once the
     * library is loaded, only the same path is accepted.
     *
     * @throws IllegalStateException if a different library is already loaded
     */
    public static void loadLibrary(Path path) {
        Objects.requireNonNull(path, "path");
        Path absolute = path.toAbsolutePath().normalize();
        synchronized (LOCK) {
            if (frozen) {
                if (!absolute.equals(requested)) {
                    throw new IllegalStateException(
                            "the Morrow library is already loaded; loadLibrary must run before first use");
                }
                return;
            }
            requested = absolute;
        }
        Native.ensureLoaded();
    }

    /** Called once from {@link Native}'s static initializer. */
    static Path freezeLibraryPath() {
        synchronized (LOCK) {
            frozen = true;
            return requested;
        }
    }

    /** The ABI version reported by the loaded library. */
    public static int abiVersion() {
        Native.ensureLoaded();
        return Native.abiVersion();
    }

    /** Morrow's canonical printable form of {@code value}, for example {@code Point(1, 0.5)}. */
    public static String canonical(MorrowValue value) {
        Native.ensureLoaded();
        return Values.canonical(value);
    }
}
