package org.morrowlang;

import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_BYTE;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.ref.Reference;
import java.nio.charset.StandardCharsets;

/** An immutable compiled program ({@code morrow_program}). Safe to share between threads. */
public final class Program implements AutoCloseable {
    private final NativeHandle handle;

    Program(MemorySegment ptr) {
        this.handle = new NativeHandle(this, ptr, Native::programFree, "Program");
    }

    /**
     * Decode and validate an MRBC bytecode image ({@code .mrb}).
     *
     * @throws MorrowException with {@link Status#BAD_BYTECODE} for an invalid image
     */
    public static Program load(byte[] image) {
        Native.ensureLoaded();
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment data = MemorySegment.NULL;
            if (image.length > 0) {
                data = arena.allocate(image.length);
                MemorySegment.copy(image, 0, data, JAVA_BYTE, 0, image.length);
            }
            MemorySegment out = arena.allocate(ADDRESS);
            Status.check(Native.programLoad(data, image.length, out), "load program");
            return new Program(out.get(ADDRESS, 0));
        }
    }

    /** Serialize the program as an MRBC bytecode image. */
    public byte[] encode() {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            Status.check(Native.programEncode(handle.get(), out), "encode program");
            return Native.takeBuffer(out.get(ADDRESS, 0));
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /** The program's deterministic logical size in bytes. */
    public long logicalSize() {
        try {
            return Native.programLogicalSize(handle.get());
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /**
     * The canonical capability manifest as JSON: exports with the externs each may call, every
     * extern, every user type, and the bytecode image's SHA-256.
     */
    public String schemaJson() {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            Status.check(Native.programSchemaJson(handle.get(), out), "schema json");
            return new String(Native.takeBuffer(out.get(ADDRESS, 0)), StandardCharsets.UTF_8);
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /**
     * The sorted externs {@code exportName} can reach, as a JSON array.
     *
     * @throws MorrowException with {@link Status#NOT_FOUND} for an unknown export
     */
    public String exportReachesJson(String exportName) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            Status.check(
                    Native.programReachesJson(handle.get(), Native.str(arena, exportName), out),
                    "reaches " + exportName);
            return new String(Native.takeBuffer(out.get(ADDRESS, 0)), StandardCharsets.UTF_8);
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Replay a recorded JSON transcript offline against this program and return the JSON replay
     * report. Throws {@link MorrowException} with {@link Status#BAD_STATE} on divergence.
     */
    public String replayJson(String transcriptJson) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            int status = Native.replayJson(handle.get(), Native.str(arena, transcriptJson), out);
            if (status != Status.OK.code()) {
                String detail = Native.lastError();
                Status s = Status.fromCode(status);
                throw new MorrowException(s, detail.isEmpty() ? "replay: " + s : detail);
            }
            return new String(Native.takeBuffer(out.get(ADDRESS, 0)), StandardCharsets.UTF_8);
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    MemorySegment ptr() {
        return handle.get();
    }

    /** Free the program. Instances created from it stay valid. Idempotent. */
    @Override
    public void close() {
        handle.close();
    }
}
