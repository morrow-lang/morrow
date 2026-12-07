package org.morrowlang;

import java.lang.foreign.MemorySegment;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;

/**
 * A program linked against host functions ({@code morrow_instance}). Safe to share between
 * threads; give each thread or concurrent run its own {@link Vm}.
 */
public final class Instance implements AutoCloseable {
    private final NativeHandle handle;
    private final Map<String, Linker.Binding> hosts;

    Instance(MemorySegment ptr, Map<String, Linker.Binding> hosts) {
        this.handle = new NativeHandle(this, ptr, Native::instanceFree, "Instance");
        this.hosts = hosts;
    }

    Linker.Binding binding(String qualifiedName) {
        return hosts.get(qualifiedName);
    }

    MemorySegment ptr() {
        return handle.get();
    }

    /** Run {@code exportName} on a fresh {@link Vm} with library default limits. */
    public Outcome call(String exportName, MorrowValue... args) {
        try (Vm vm = new Vm()) {
            return vm.call(this, exportName, List.of(args), null, Morrow.UNLIMITED_SLICE);
        }
    }

    /**
     * Run {@code exportName} to completion on the calling thread. Blocking host functions are
     * fine on a virtual thread: they run outside any native frame.
     *
     * @param limits budgets, or {@code null} for the library defaults
     * @throws TrapException when the run traps
     */
    public Outcome call(Vm vm, String exportName, List<MorrowValue> args, Limits limits) {
        return vm.call(this, exportName, args, limits, Morrow.UNLIMITED_SLICE);
    }

    /** Like {@link #call(Vm, String, List, Limits)} with each native slice bounded by {@code sliceFuel}. */
    public Outcome call(Vm vm, String exportName, List<MorrowValue> args, Limits limits, long sliceFuel) {
        return vm.call(this, exportName, args, limits, sliceFuel);
    }

    /**
     * Run {@code exportName} asynchronously on {@code vm}. See {@link Vm#callAsync(Instance,
     * String, List, Limits, long, Executor)}; {@code future.cancel(true)} cancels the run.
     */
    public CompletableFuture<Outcome> callAsync(
            Vm vm, String exportName, List<MorrowValue> args, Limits limits, long sliceFuel, Executor executor) {
        return vm.callAsync(this, exportName, args, limits, sliceFuel, executor);
    }

    /**
     * Run {@code exportName} asynchronously on a fresh {@link Vm} driven by virtual threads,
     * with library default limits. The VM is freed when the future completes.
     */
    public CompletableFuture<Outcome> callAsync(String exportName, List<MorrowValue> args) {
        Vm vm = new Vm();
        return vm.callAsync(this, exportName, args, null, Morrow.UNLIMITED_SLICE, Vm.VIRTUAL_THREADS, true);
    }

    /** Free the instance. Active stepped runs keep their own reference. Idempotent. */
    @Override
    public void close() {
        handle.close();
    }
}
