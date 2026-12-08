package org.morrowlang;

import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_BOOLEAN;
import static java.lang.foreign.ValueLayout.JAVA_DOUBLE;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.MemoryLayout;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SegmentAllocator;
import java.lang.foreign.StructLayout;
import java.lang.foreign.SymbolLookup;
import java.lang.invoke.MethodHandle;
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/**
 * Downcall handles for every function in {@code c/include/morrow.h} (C ABI version 1), built
 * with the Java 22+ Foreign Function and Memory API. No JNI code and no upcall stubs: host
 * functions run through {@code morrow_linker_defer} and the stepped VM API.
 *
 * <p>The library is located in this order:
 *
 * <ol>
 *   <li>the path given to {@link Morrow#loadLibrary(Path)} before first use,
 *   <li>the {@code morrow.lib} system property,
 *   <li>the {@code MORROW_LIB} environment variable,
 *   <li>{@code System.mapLibraryName("morrow_ffi")} on the platform loader's search path,
 *   <li>{@code target/debug} and {@code target/release} in the working directory or a parent.
 * </ol>
 */
// Native is the one place that loads the library and creates downcall handles, so it opts
// into restricted FFM methods; run with --enable-native-access=ALL-UNNAMED (or the module).
@SuppressWarnings("restricted")
final class Native {
    private Native() {}

    static final int ABI_VERSION = 1;

    // morrow_status
    static final int OK = 0;
    static final int ERR_TRAP = 4;

    // morrow_value_kind
    static final int VAL_UNIT = 0;
    static final int VAL_BOOL = 1;
    static final int VAL_INT = 2;
    static final int VAL_FLOAT = 3;
    static final int VAL_STRING = 4;
    static final int VAL_LIST = 5;
    static final int VAL_MAP = 6;
    static final int VAL_RECORD = 7;
    static final int VAL_VARIANT = 8;

    // morrow_step_kind
    static final int STEP_DONE = 0;
    static final int STEP_YIELDED = 1;
    static final int STEP_HOST_CALL = 2;

    // size_t is mapped to JAVA_LONG: the static initializer rejects non-64-bit platforms.

    /** {@code morrow_str { const char *ptr; size_t len; }}. */
    static final StructLayout MORROW_STR =
            MemoryLayout.structLayout(ADDRESS.withName("ptr"), JAVA_LONG.withName("len"))
                    .withName("morrow_str");

    /** {@code morrow_bytes { const uint8_t *ptr; size_t len; }}. */
    static final StructLayout MORROW_BYTES =
            MemoryLayout.structLayout(ADDRESS.withName("ptr"), JAVA_LONG.withName("len"))
                    .withName("morrow_bytes");

    /** {@code morrow_limits { uint64_t fuel; uint64_t memory_bytes; uint32_t call_depth; }}. */
    static final StructLayout MORROW_LIMITS =
            MemoryLayout.structLayout(
                            JAVA_LONG.withName("fuel"),
                            JAVA_LONG.withName("memory_bytes"),
                            JAVA_INT.withName("call_depth"),
                            MemoryLayout.paddingLayout(4))
                    .withName("morrow_limits");

    /** {@code morrow_stats { uint64_t fuel_used; uint64_t mem_peak; }}. */
    static final StructLayout MORROW_STATS =
            MemoryLayout.structLayout(JAVA_LONG.withName("fuel_used"), JAVA_LONG.withName("mem_peak"))
                    .withName("morrow_stats");

    private static final java.lang.foreign.Linker LINKER = java.lang.foreign.Linker.nativeLinker();
    private static final List<String> MISSING = new ArrayList<>();
    private static final SymbolLookup LOOKUP;
    private static final String LOAD_ERROR_MESSAGE;
    private static final Throwable LOAD_ERROR_CAUSE;
    private static final boolean UNSUPPORTED_PLATFORM;

    static {
        SymbolLookup lookup = null;
        String message = null;
        Throwable cause = null;
        boolean unsupported = false;
        Path requested = Morrow.freezeLibraryPath();
        if (ADDRESS.byteSize() != 8) {
            unsupported = true;
            message = "Morrow's Java binding requires a 64-bit JVM (size_t is mapped to a 64-bit long)";
        } else {
            try {
                lookup = open(requested);
            } catch (RuntimeException e) {
                message = e.getMessage();
                cause = e;
            }
        }
        LOOKUP = lookup;
        LOAD_ERROR_MESSAGE = message;
        LOAD_ERROR_CAUSE = cause;
        UNSUPPORTED_PLATFORM = unsupported;
    }

    private static SymbolLookup open(Path requested) {
        Arena global = Arena.global();
        if (requested != null) {
            return SymbolLookup.libraryLookup(requested, global);
        }
        String prop = System.getProperty("morrow.lib");
        if (prop != null && !prop.isBlank()) {
            return SymbolLookup.libraryLookup(Path.of(prop), global);
        }
        String env = System.getenv("MORROW_LIB");
        if (env != null && !env.isBlank()) {
            return SymbolLookup.libraryLookup(Path.of(env), global);
        }
        String fileName = System.mapLibraryName("morrow_ffi");
        List<String> tried = new ArrayList<>();
        try {
            return SymbolLookup.libraryLookup(fileName, global);
        } catch (IllegalArgumentException e) {
            tried.add(fileName + " (loader search path)");
        }
        Path dir = Path.of("").toAbsolutePath();
        while (dir != null) {
            for (String profile : new String[] {"debug", "release"}) {
                Path candidate = dir.resolve("target").resolve(profile).resolve(fileName);
                if (Files.isRegularFile(candidate)) {
                    return SymbolLookup.libraryLookup(candidate, global);
                }
            }
            dir = dir.getParent();
        }
        tried.add("target/debug and target/release in the working directory and its parents");
        throw new IllegalArgumentException(
                "could not load the Morrow shared library; build it with `cargo build -p morrow-ffi` and"
                        + " pass -Dmorrow.lib=<path>, set MORROW_LIB, or call Morrow.loadLibrary(path)."
                        + " Tried: "
                        + String.join(", ", tried));
    }

    private static MethodHandle h(String name, FunctionDescriptor descriptor) {
        if (LOOKUP == null) {
            return null;
        }
        MemorySegment symbol = LOOKUP.find(name).orElse(null);
        if (symbol == null) {
            MISSING.add(name);
            return null;
        }
        return LINKER.downcallHandle(symbol, descriptor);
    }

    private static final FunctionDescriptor FREE = FunctionDescriptor.ofVoid(ADDRESS);

    // ABI version
    private static final MethodHandle morrow_abi_version = h("morrow_abi_version", FunctionDescriptor.of(JAVA_INT));

    // Buffers
    private static final MethodHandle morrow_buffer_bytes =
            h("morrow_buffer_bytes", FunctionDescriptor.of(MORROW_BYTES, ADDRESS));
    private static final MethodHandle morrow_buffer_free = h("morrow_buffer_free", FREE);

    // Sources and compilation
    private static final MethodHandle morrow_sources_new = h("morrow_sources_new", FunctionDescriptor.of(ADDRESS));
    private static final MethodHandle morrow_sources_add =
            h("morrow_sources_add", FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR, MORROW_STR));
    private static final MethodHandle morrow_sources_free = h("morrow_sources_free", FREE);
    private static final MethodHandle morrow_compile =
            h("morrow_compile", FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_program_load =
            h("morrow_program_load", FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_LONG, ADDRESS));
    private static final MethodHandle morrow_program_encode =
            h("morrow_program_encode", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_program_logical_size =
            h("morrow_program_logical_size", FunctionDescriptor.of(JAVA_LONG, ADDRESS));
    private static final MethodHandle morrow_program_schema_json =
            h("morrow_program_schema_json", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_program_reaches_json =
            h("morrow_program_reaches_json", FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR, ADDRESS));
    private static final MethodHandle morrow_program_free = h("morrow_program_free", FREE);

    // Diagnostics
    private static final MethodHandle morrow_diagnostics_count =
            h("morrow_diagnostics_count", FunctionDescriptor.of(JAVA_LONG, ADDRESS));
    private static final MethodHandle morrow_diagnostics_json =
            h("morrow_diagnostics_json", FunctionDescriptor.of(MORROW_STR, ADDRESS));
    private static final MethodHandle morrow_diagnostics_free = h("morrow_diagnostics_free", FREE);

    // Host callbacks. Resolved so the binding checks every ABI v1 symbol, but never called:
    // this binding passes no C function pointers and uses deferred host calls only.
    static final MethodHandle morrow_call_charge_fuel =
            h("morrow_call_charge_fuel", FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_LONG));
    static final MethodHandle morrow_call_set_error =
            h("morrow_call_set_error", FunctionDescriptor.ofVoid(ADDRESS, MORROW_STR));
    static final MethodHandle morrow_linker_bind =
            h(
                    "morrow_linker_bind",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR, ADDRESS, ADDRESS, ADDRESS));

    // Linking
    private static final MethodHandle morrow_linker_new = h("morrow_linker_new", FunctionDescriptor.of(ADDRESS));
    private static final MethodHandle morrow_linker_defer =
            h("morrow_linker_defer", FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR));
    private static final MethodHandle morrow_linker_instantiate =
            h("morrow_linker_instantiate", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_linker_free = h("morrow_linker_free", FREE);
    private static final MethodHandle morrow_instance_free = h("morrow_instance_free", FREE);

    // Virtual machine execution
    private static final MethodHandle morrow_vm_new = h("morrow_vm_new", FunctionDescriptor.of(ADDRESS));
    private static final MethodHandle morrow_vm_set_recording =
            h("morrow_vm_set_recording", FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_BOOLEAN));
    private static final MethodHandle morrow_vm_take_transcript_json =
            h("morrow_vm_take_transcript_json", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_replay_json =
            h("morrow_replay_json", FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR, ADDRESS));
    private static final MethodHandle morrow_last_error =
            h("morrow_last_error", FunctionDescriptor.of(MORROW_STR));
    static final MethodHandle morrow_vm_call =
            h(
                    "morrow_vm_call",
                    FunctionDescriptor.of(
                            JAVA_INT, ADDRESS, ADDRESS, MORROW_STR, ADDRESS, JAVA_LONG, ADDRESS, ADDRESS, ADDRESS,
                            ADDRESS));
    private static final MethodHandle morrow_vm_start =
            h(
                    "morrow_vm_start",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS, MORROW_STR, ADDRESS, JAVA_LONG, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_vm_resume =
            h(
                    "morrow_vm_resume",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_LONG, ADDRESS, ADDRESS, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_vm_pending_call =
            h("morrow_vm_pending_call", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_vm_provide =
            h("morrow_vm_provide", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS, JAVA_LONG));
    private static final MethodHandle morrow_vm_provide_error =
            h("morrow_vm_provide_error", FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR));
    private static final MethodHandle morrow_vm_cancel = h("morrow_vm_cancel", FREE);
    private static final MethodHandle morrow_vm_free = h("morrow_vm_free", FREE);

    // Trap inspection
    private static final MethodHandle morrow_trap_kind_get =
            h("morrow_trap_kind_get", FunctionDescriptor.of(JAVA_INT, ADDRESS));
    private static final MethodHandle morrow_trap_message =
            h("morrow_trap_message", FunctionDescriptor.of(MORROW_STR, ADDRESS));
    private static final MethodHandle morrow_trap_json =
            h("morrow_trap_json", FunctionDescriptor.of(MORROW_STR, ADDRESS));
    private static final MethodHandle morrow_trap_stats =
            h("morrow_trap_stats", FunctionDescriptor.of(MORROW_STATS, ADDRESS));
    private static final MethodHandle morrow_trap_free = h("morrow_trap_free", FREE);

    // Value construction
    private static final MethodHandle morrow_value_unit = h("morrow_value_unit", FunctionDescriptor.of(ADDRESS));
    private static final MethodHandle morrow_value_bool =
            h("morrow_value_bool", FunctionDescriptor.of(ADDRESS, JAVA_BOOLEAN));
    private static final MethodHandle morrow_value_int =
            h("morrow_value_int", FunctionDescriptor.of(ADDRESS, JAVA_LONG));
    private static final MethodHandle morrow_value_float =
            h("morrow_value_float", FunctionDescriptor.of(JAVA_INT, JAVA_DOUBLE, ADDRESS));
    private static final MethodHandle morrow_value_string =
            h("morrow_value_string", FunctionDescriptor.of(JAVA_INT, MORROW_STR, ADDRESS));
    private static final MethodHandle morrow_value_list_new =
            h("morrow_value_list_new", FunctionDescriptor.of(ADDRESS));
    private static final MethodHandle morrow_value_list_push =
            h("morrow_value_list_push", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_map_new = h("morrow_value_map_new", FunctionDescriptor.of(ADDRESS));
    private static final MethodHandle morrow_value_map_insert_int =
            h("morrow_value_map_insert_int", FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_LONG, ADDRESS));
    private static final MethodHandle morrow_value_map_insert_str =
            h("morrow_value_map_insert_str", FunctionDescriptor.of(JAVA_INT, ADDRESS, MORROW_STR, ADDRESS));
    private static final MethodHandle morrow_value_record_new =
            h("morrow_value_record_new", FunctionDescriptor.of(JAVA_INT, MORROW_STR, ADDRESS, JAVA_LONG, ADDRESS));
    private static final MethodHandle morrow_value_variant_new =
            h(
                    "morrow_value_variant_new",
                    FunctionDescriptor.of(JAVA_INT, MORROW_STR, MORROW_STR, ADDRESS, JAVA_LONG, ADDRESS));

    // Value inspection
    private static final MethodHandle morrow_value_kind_get =
            h("morrow_value_kind_get", FunctionDescriptor.of(JAVA_INT, ADDRESS));
    private static final MethodHandle morrow_value_as_bool =
            h("morrow_value_as_bool", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_as_int =
            h("morrow_value_as_int", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_as_float =
            h("morrow_value_as_float", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_as_str =
            h("morrow_value_as_str", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_len =
            h("morrow_value_len", FunctionDescriptor.of(JAVA_LONG, ADDRESS));
    private static final MethodHandle morrow_value_list_get =
            h("morrow_value_list_get", FunctionDescriptor.of(ADDRESS, ADDRESS, JAVA_LONG));
    private static final MethodHandle morrow_value_field_get =
            h("morrow_value_field_get", FunctionDescriptor.of(ADDRESS, ADDRESS, JAVA_LONG));
    private static final MethodHandle morrow_value_map_entry =
            h(
                    "morrow_value_map_entry",
                    FunctionDescriptor.of(JAVA_INT, ADDRESS, JAVA_LONG, ADDRESS, ADDRESS, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_type_name =
            h("morrow_value_type_name", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_variant_name =
            h("morrow_value_variant_name", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_format_canonical =
            h("morrow_value_format_canonical", FunctionDescriptor.of(JAVA_INT, ADDRESS, ADDRESS));
    private static final MethodHandle morrow_value_free = h("morrow_value_free", FREE);

    private static final String READY_ERROR = readyError();

    private static String readyError() {
        if (LOAD_ERROR_MESSAGE != null) {
            return LOAD_ERROR_MESSAGE;
        }
        if (!MISSING.isEmpty()) {
            return "the Morrow shared library lacks C ABI v1 symbols: " + String.join(", ", MISSING);
        }
        int version;
        try {
            version = (int) morrow_abi_version.invokeExact();
        } catch (Throwable t) {
            return "morrow_abi_version failed: " + t;
        }
        if (version != ABI_VERSION) {
            return "the Morrow shared library reports C ABI version "
                    + Integer.toUnsignedString(version)
                    + " but this binding needs version "
                    + ABI_VERSION;
        }
        return null;
    }

    /** Throws a clean exception when the library could not be loaded or does not match. */
    static void ensureLoaded() {
        if (READY_ERROR == null) {
            return;
        }
        if (UNSUPPORTED_PLATFORM) {
            throw new UnsupportedOperationException(READY_ERROR);
        }
        throw new MorrowException(Status.INTERNAL, READY_ERROR, LOAD_ERROR_CAUSE);
    }

    private static MorrowException wrap(String fn, Throwable t) {
        if (t instanceof RuntimeException r) {
            throw r;
        }
        if (t instanceof Error e) {
            throw e;
        }
        return new MorrowException(Status.INTERNAL, fn + " failed: " + t, t);
    }

    // ---------------------------------------------------------------------------------------
    // Strings
    // ---------------------------------------------------------------------------------------

    /** Strict UTF-8 encoding: unpaired surrogates are an error, never silently replaced. */
    static byte[] utf8(String s) {
        try {
            ByteBuffer bb = StandardCharsets.UTF_8
                    .newEncoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .encode(CharBuffer.wrap(s));
            byte[] out = new byte[bb.remaining()];
            bb.get(out);
            return out;
        } catch (CharacterCodingException e) {
            throw new IllegalArgumentException("string is not valid Unicode (unpaired surrogate)", e);
        }
    }

    /** A {@code morrow_str} viewing {@code bytes}, allocated in {@code arena}. */
    static MemorySegment str(Arena arena, byte[] bytes) {
        MemorySegment s = arena.allocate(MORROW_STR);
        if (bytes.length > 0) {
            MemorySegment data = arena.allocate(bytes.length);
            MemorySegment.copy(bytes, 0, data, JAVA_BYTE_LAYOUT, 0, bytes.length);
            s.set(ADDRESS, 0, data);
        } else {
            s.set(ADDRESS, 0, MemorySegment.NULL);
        }
        s.set(JAVA_LONG, 8, bytes.length);
        return s;
    }

    static MemorySegment str(Arena arena, String s) {
        return str(arena, utf8(s));
    }

    private static final java.lang.foreign.ValueLayout.OfByte JAVA_BYTE_LAYOUT = java.lang.foreign.ValueLayout.JAVA_BYTE;

    /** Copy the bytes of a borrowed {@code morrow_str} or {@code morrow_bytes} struct. */
    static byte[] bytes(MemorySegment slice) {
        MemorySegment ptr = slice.get(ADDRESS, 0);
        long len = slice.get(JAVA_LONG, 8);
        if (isNull(ptr) || len == 0) {
            return new byte[0];
        }
        if (len < 0 || len > Integer.MAX_VALUE - 8) {
            throw new MorrowException(Status.INTERNAL, "slice too large for a Java array: " + len);
        }
        return ptr.reinterpret(len).toArray(JAVA_BYTE_LAYOUT);
    }

    static String string(MemorySegment slice) {
        return new String(bytes(slice), StandardCharsets.UTF_8);
    }

    // ---------------------------------------------------------------------------------------
    // Typed wrappers. Each uses invokeExact against a static final handle.
    // ---------------------------------------------------------------------------------------

    static int abiVersion() {
        try {
            return (int) morrow_abi_version.invokeExact();
        } catch (Throwable t) {
            throw wrap("morrow_abi_version", t);
        }
    }

    static MemorySegment bufferBytes(SegmentAllocator alloc, MemorySegment buf) {
        try {
            return (MemorySegment) morrow_buffer_bytes.invokeExact(alloc, buf);
        } catch (Throwable t) {
            throw wrap("morrow_buffer_bytes", t);
        }
    }

    static void bufferFree(MemorySegment buf) {
        try {
            morrow_buffer_free.invokeExact(buf);
        } catch (Throwable t) {
            throw wrap("morrow_buffer_free", t);
        }
    }

    /** Copy an owned {@code morrow_buffer*} into a byte array and free it. */
    static byte[] takeBuffer(MemorySegment buf) {
        if (isNull(buf)) {
            return new byte[0];
        }
        try (Arena arena = Arena.ofConfined()) {
            return bytes(bufferBytes(arena, buf));
        } finally {
            bufferFree(buf);
        }
    }

    static MemorySegment sourcesNew() {
        try {
            return (MemorySegment) morrow_sources_new.invokeExact();
        } catch (Throwable t) {
            throw wrap("morrow_sources_new", t);
        }
    }

    static int sourcesAdd(MemorySegment sources, MemorySegment name, MemorySegment text) {
        try {
            return (int) morrow_sources_add.invokeExact(sources, name, text);
        } catch (Throwable t) {
            throw wrap("morrow_sources_add", t);
        }
    }

    static void sourcesFree(MemorySegment sources) {
        try {
            morrow_sources_free.invokeExact(sources);
        } catch (Throwable t) {
            throw wrap("morrow_sources_free", t);
        }
    }

    static int compile(MemorySegment sources, MemorySegment root, MemorySegment outProgram, MemorySegment outDiags) {
        try {
            return (int) morrow_compile.invokeExact(sources, root, outProgram, outDiags);
        } catch (Throwable t) {
            throw wrap("morrow_compile", t);
        }
    }

    static int programLoad(MemorySegment bytes, long len, MemorySegment outProgram) {
        try {
            return (int) morrow_program_load.invokeExact(bytes, len, outProgram);
        } catch (Throwable t) {
            throw wrap("morrow_program_load", t);
        }
    }

    static int programEncode(MemorySegment program, MemorySegment outBuf) {
        try {
            return (int) morrow_program_encode.invokeExact(program, outBuf);
        } catch (Throwable t) {
            throw wrap("morrow_program_encode", t);
        }
    }

    static long programLogicalSize(MemorySegment program) {
        try {
            return (long) morrow_program_logical_size.invokeExact(program);
        } catch (Throwable t) {
            throw wrap("morrow_program_logical_size", t);
        }
    }

    static int programSchemaJson(MemorySegment program, MemorySegment outBuf) {
        try {
            return (int) morrow_program_schema_json.invokeExact(program, outBuf);
        } catch (Throwable t) {
            throw wrap("morrow_program_schema_json", t);
        }
    }

    static int programReachesJson(MemorySegment program, MemorySegment export, MemorySegment outBuf) {
        try {
            return (int) morrow_program_reaches_json.invokeExact(program, export, outBuf);
        } catch (Throwable t) {
            throw wrap("morrow_program_reaches_json", t);
        }
    }

    static void programFree(MemorySegment program) {
        try {
            morrow_program_free.invokeExact(program);
        } catch (Throwable t) {
            throw wrap("morrow_program_free", t);
        }
    }

    static long diagnosticsCount(MemorySegment diags) {
        try {
            return (long) morrow_diagnostics_count.invokeExact(diags);
        } catch (Throwable t) {
            throw wrap("morrow_diagnostics_count", t);
        }
    }

    static MemorySegment diagnosticsJson(SegmentAllocator alloc, MemorySegment diags) {
        try {
            return (MemorySegment) morrow_diagnostics_json.invokeExact(alloc, diags);
        } catch (Throwable t) {
            throw wrap("morrow_diagnostics_json", t);
        }
    }

    static void diagnosticsFree(MemorySegment diags) {
        try {
            morrow_diagnostics_free.invokeExact(diags);
        } catch (Throwable t) {
            throw wrap("morrow_diagnostics_free", t);
        }
    }

    static MemorySegment linkerNew() {
        try {
            return (MemorySegment) morrow_linker_new.invokeExact();
        } catch (Throwable t) {
            throw wrap("morrow_linker_new", t);
        }
    }

    static int linkerDefer(MemorySegment linker, MemorySegment name) {
        try {
            return (int) morrow_linker_defer.invokeExact(linker, name);
        } catch (Throwable t) {
            throw wrap("morrow_linker_defer", t);
        }
    }

    static int linkerInstantiate(MemorySegment linker, MemorySegment program, MemorySegment outInstance) {
        try {
            return (int) morrow_linker_instantiate.invokeExact(linker, program, outInstance);
        } catch (Throwable t) {
            throw wrap("morrow_linker_instantiate", t);
        }
    }

    static void linkerFree(MemorySegment linker) {
        try {
            morrow_linker_free.invokeExact(linker);
        } catch (Throwable t) {
            throw wrap("morrow_linker_free", t);
        }
    }

    static void instanceFree(MemorySegment instance) {
        try {
            morrow_instance_free.invokeExact(instance);
        } catch (Throwable t) {
            throw wrap("morrow_instance_free", t);
        }
    }

    static MemorySegment vmNew() {
        try {
            return (MemorySegment) morrow_vm_new.invokeExact();
        } catch (Throwable t) {
            throw wrap("morrow_vm_new", t);
        }
    }

    static int vmStart(
            MemorySegment vm,
            MemorySegment instance,
            MemorySegment export,
            MemorySegment args,
            long argc,
            MemorySegment limits,
            MemorySegment outTrap) {
        try {
            return (int) morrow_vm_start.invokeExact(vm, instance, export, args, argc, limits, outTrap);
        } catch (Throwable t) {
            throw wrap("morrow_vm_start", t);
        }
    }

    static int vmResume(
            MemorySegment vm,
            long sliceFuel,
            MemorySegment outKind,
            MemorySegment outResult,
            MemorySegment outTrap,
            MemorySegment outStats) {
        try {
            return (int) morrow_vm_resume.invokeExact(vm, sliceFuel, outKind, outResult, outTrap, outStats);
        } catch (Throwable t) {
            throw wrap("morrow_vm_resume", t);
        }
    }

    static int vmPendingCall(MemorySegment vm, MemorySegment outName, MemorySegment outArgs, MemorySegment outArgc) {
        try {
            return (int) morrow_vm_pending_call.invokeExact(vm, outName, outArgs, outArgc);
        } catch (Throwable t) {
            throw wrap("morrow_vm_pending_call", t);
        }
    }

    static int vmProvide(MemorySegment vm, MemorySegment reply, long hostFuel) {
        try {
            return (int) morrow_vm_provide.invokeExact(vm, reply, hostFuel);
        } catch (Throwable t) {
            throw wrap("morrow_vm_provide", t);
        }
    }

    static int vmProvideError(MemorySegment vm, MemorySegment message) {
        try {
            return (int) morrow_vm_provide_error.invokeExact(vm, message);
        } catch (Throwable t) {
            throw wrap("morrow_vm_provide_error", t);
        }
    }

    static void vmCancel(MemorySegment vm) {
        try {
            morrow_vm_cancel.invokeExact(vm);
        } catch (Throwable t) {
            throw wrap("morrow_vm_cancel", t);
        }
    }

    static int vmSetRecording(MemorySegment vm, boolean enabled) {
        try {
            return (int) morrow_vm_set_recording.invokeExact(vm, enabled);
        } catch (Throwable t) {
            throw wrap("morrow_vm_set_recording", t);
        }
    }

    static int vmTakeTranscriptJson(MemorySegment vm, MemorySegment outBuf) {
        try {
            return (int) morrow_vm_take_transcript_json.invokeExact(vm, outBuf);
        } catch (Throwable t) {
            throw wrap("morrow_vm_take_transcript_json", t);
        }
    }

    static int replayJson(MemorySegment program, MemorySegment transcript, MemorySegment outBuf) {
        try {
            return (int) morrow_replay_json.invokeExact(program, transcript, outBuf);
        } catch (Throwable t) {
            throw wrap("morrow_replay_json", t);
        }
    }

    static String lastError() {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment view = (MemorySegment) morrow_last_error.invokeExact((SegmentAllocator) arena);
            return string(view);
        } catch (Throwable t) {
            throw wrap("morrow_last_error", t);
        }
    }

    static void vmFree(MemorySegment vm) {
        try {
            morrow_vm_free.invokeExact(vm);
        } catch (Throwable t) {
            throw wrap("morrow_vm_free", t);
        }
    }

    static int trapKind(MemorySegment trap) {
        try {
            return (int) morrow_trap_kind_get.invokeExact(trap);
        } catch (Throwable t) {
            throw wrap("morrow_trap_kind_get", t);
        }
    }

    static MemorySegment trapMessage(SegmentAllocator alloc, MemorySegment trap) {
        try {
            return (MemorySegment) morrow_trap_message.invokeExact(alloc, trap);
        } catch (Throwable t) {
            throw wrap("morrow_trap_message", t);
        }
    }

    static MemorySegment trapJson(SegmentAllocator alloc, MemorySegment trap) {
        try {
            return (MemorySegment) morrow_trap_json.invokeExact(alloc, trap);
        } catch (Throwable t) {
            throw wrap("morrow_trap_json", t);
        }
    }

    static MemorySegment trapStats(SegmentAllocator alloc, MemorySegment trap) {
        try {
            return (MemorySegment) morrow_trap_stats.invokeExact(alloc, trap);
        } catch (Throwable t) {
            throw wrap("morrow_trap_stats", t);
        }
    }

    static void trapFree(MemorySegment trap) {
        try {
            morrow_trap_free.invokeExact(trap);
        } catch (Throwable t) {
            throw wrap("morrow_trap_free", t);
        }
    }

    static MemorySegment valueUnit() {
        try {
            return (MemorySegment) morrow_value_unit.invokeExact();
        } catch (Throwable t) {
            throw wrap("morrow_value_unit", t);
        }
    }

    static MemorySegment valueBool(boolean v) {
        try {
            return (MemorySegment) morrow_value_bool.invokeExact(v);
        } catch (Throwable t) {
            throw wrap("morrow_value_bool", t);
        }
    }

    static MemorySegment valueInt(long v) {
        try {
            return (MemorySegment) morrow_value_int.invokeExact(v);
        } catch (Throwable t) {
            throw wrap("morrow_value_int", t);
        }
    }

    static int valueFloat(double v, MemorySegment out) {
        try {
            return (int) morrow_value_float.invokeExact(v, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_float", t);
        }
    }

    static int valueString(MemorySegment s, MemorySegment out) {
        try {
            return (int) morrow_value_string.invokeExact(s, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_string", t);
        }
    }

    static MemorySegment valueListNew() {
        try {
            return (MemorySegment) morrow_value_list_new.invokeExact();
        } catch (Throwable t) {
            throw wrap("morrow_value_list_new", t);
        }
    }

    static int valueListPush(MemorySegment list, MemorySegment elem) {
        try {
            return (int) morrow_value_list_push.invokeExact(list, elem);
        } catch (Throwable t) {
            throw wrap("morrow_value_list_push", t);
        }
    }

    static MemorySegment valueMapNew() {
        try {
            return (MemorySegment) morrow_value_map_new.invokeExact();
        } catch (Throwable t) {
            throw wrap("morrow_value_map_new", t);
        }
    }

    static int valueMapInsertInt(MemorySegment map, long key, MemorySegment val) {
        try {
            return (int) morrow_value_map_insert_int.invokeExact(map, key, val);
        } catch (Throwable t) {
            throw wrap("morrow_value_map_insert_int", t);
        }
    }

    static int valueMapInsertStr(MemorySegment map, MemorySegment key, MemorySegment val) {
        try {
            return (int) morrow_value_map_insert_str.invokeExact(map, key, val);
        } catch (Throwable t) {
            throw wrap("morrow_value_map_insert_str", t);
        }
    }

    static int valueRecordNew(MemorySegment typeName, MemorySegment fields, long count, MemorySegment out) {
        try {
            return (int) morrow_value_record_new.invokeExact(typeName, fields, count, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_record_new", t);
        }
    }

    static int valueVariantNew(
            MemorySegment typeName, MemorySegment variantName, MemorySegment fields, long count, MemorySegment out) {
        try {
            return (int) morrow_value_variant_new.invokeExact(typeName, variantName, fields, count, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_variant_new", t);
        }
    }

    static int valueKind(MemorySegment val) {
        try {
            return (int) morrow_value_kind_get.invokeExact(val);
        } catch (Throwable t) {
            throw wrap("morrow_value_kind_get", t);
        }
    }

    static int valueAsBool(MemorySegment val, MemorySegment out) {
        try {
            return (int) morrow_value_as_bool.invokeExact(val, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_as_bool", t);
        }
    }

    static int valueAsInt(MemorySegment val, MemorySegment out) {
        try {
            return (int) morrow_value_as_int.invokeExact(val, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_as_int", t);
        }
    }

    static int valueAsFloat(MemorySegment val, MemorySegment out) {
        try {
            return (int) morrow_value_as_float.invokeExact(val, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_as_float", t);
        }
    }

    static int valueAsStr(MemorySegment val, MemorySegment out) {
        try {
            return (int) morrow_value_as_str.invokeExact(val, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_as_str", t);
        }
    }

    static long valueLen(MemorySegment val) {
        try {
            return (long) morrow_value_len.invokeExact(val);
        } catch (Throwable t) {
            throw wrap("morrow_value_len", t);
        }
    }

    static MemorySegment valueListGet(MemorySegment val, long index) {
        try {
            return (MemorySegment) morrow_value_list_get.invokeExact(val, index);
        } catch (Throwable t) {
            throw wrap("morrow_value_list_get", t);
        }
    }

    static MemorySegment valueFieldGet(MemorySegment val, long index) {
        try {
            return (MemorySegment) morrow_value_field_get.invokeExact(val, index);
        } catch (Throwable t) {
            throw wrap("morrow_value_field_get", t);
        }
    }

    static int valueMapEntry(
            MemorySegment val,
            long index,
            MemorySegment outKeyKind,
            MemorySegment outIntKey,
            MemorySegment outStrKey,
            MemorySegment outValue) {
        try {
            return (int) morrow_value_map_entry.invokeExact(val, index, outKeyKind, outIntKey, outStrKey, outValue);
        } catch (Throwable t) {
            throw wrap("morrow_value_map_entry", t);
        }
    }

    static int valueTypeName(MemorySegment val, MemorySegment out) {
        try {
            return (int) morrow_value_type_name.invokeExact(val, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_type_name", t);
        }
    }

    static int valueVariantName(MemorySegment val, MemorySegment out) {
        try {
            return (int) morrow_value_variant_name.invokeExact(val, out);
        } catch (Throwable t) {
            throw wrap("morrow_value_variant_name", t);
        }
    }

    static int valueFormatCanonical(MemorySegment val, MemorySegment outBuf) {
        try {
            return (int) morrow_value_format_canonical.invokeExact(val, outBuf);
        } catch (Throwable t) {
            throw wrap("morrow_value_format_canonical", t);
        }
    }

    static void valueFree(MemorySegment val) {
        try {
            morrow_value_free.invokeExact(val);
        } catch (Throwable t) {
            throw wrap("morrow_value_free", t);
        }
    }

    static boolean isNull(MemorySegment p) {
        return p.address() == 0;
    }
}
