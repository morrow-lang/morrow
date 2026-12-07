package org.morrowlang;

import static java.lang.foreign.ValueLayout.ADDRESS;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.ref.Reference;
import java.util.Map;

/** A set of named in-memory modules ({@code morrow_sources}). Not thread-safe. */
public final class SourceSet implements AutoCloseable {
    private final NativeHandle handle;

    public SourceSet() {
        Native.ensureLoaded();
        this.handle = new NativeHandle(this, Native.sourcesNew(), Native::sourcesFree, "SourceSet");
    }

    /** A source set holding every {@code name -> text} module of {@code modules}. */
    public static SourceSet of(Map<String, String> modules) {
        SourceSet sources = new SourceSet();
        try {
            modules.forEach(sources::add);
        } catch (RuntimeException e) {
            sources.close();
            throw e;
        }
        return sources;
    }

    /** Register module {@code name}. */
    public SourceSet add(String name, String text) {
        return add(name, Native.utf8(text));
    }

    /** Register module {@code name}; {@code text} must be valid UTF-8 ({@link Status#UTF8}). */
    public SourceSet add(String name, byte[] text) {
        try (Arena arena = Arena.ofConfined()) {
            Status.check(
                    Native.sourcesAdd(handle.get(), Native.str(arena, name), Native.str(arena, text)),
                    "add source " + name);
            return this;
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Compile starting at module {@code root}.
     *
     * @throws CompileException with the diagnostics JSON when compilation fails
     */
    public Program compile(String root) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment outProgram = arena.allocate(ADDRESS);
            MemorySegment outDiags = arena.allocate(ADDRESS);
            int status = Native.compile(handle.get(), Native.str(arena, root), outProgram, outDiags);
            MemorySegment diags = outDiags.get(ADDRESS, 0);
            if (status == Native.OK) {
                if (!Native.isNull(diags)) {
                    Native.diagnosticsFree(diags);
                }
                return new Program(outProgram.get(ADDRESS, 0));
            }
            if (!Native.isNull(diags)) {
                String json;
                long count;
                try {
                    json = Native.string(Native.diagnosticsJson(arena, diags));
                    count = Native.diagnosticsCount(diags);
                } finally {
                    Native.diagnosticsFree(diags);
                }
                throw new CompileException(json, count);
            }
            Status.check(status, "compile " + root);
            throw new MorrowException(Status.INTERNAL, "compile: unreachable");
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /** Free the source set. Idempotent. */
    @Override
    public void close() {
        handle.close();
    }
}
