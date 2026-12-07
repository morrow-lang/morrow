package org.morrowlang;

import static java.lang.foreign.ValueLayout.ADDRESS;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.ref.Reference;
import java.util.HashMap;
import java.util.Map;
import java.util.Objects;

/**
 * A registry of host functions ({@code morrow_linker}). Not thread-safe.
 *
 * <p>Every binding is registered with {@code morrow_linker_defer}: the VM suspends at each
 * host call and the driving loop in {@link Vm} runs the Java function. No native code ever
 * calls back into the JVM.
 */
public final class Linker implements AutoCloseable {
    /** A bound host function. */
    sealed interface Binding {
        record Sync(HostFunction fn) implements Binding {}

        record Async(AsyncHostFunction fn) implements Binding {}
    }

    private final NativeHandle handle;
    private final Map<String, Binding> hosts = new HashMap<>();

    public Linker() {
        Native.ensureLoaded();
        this.handle = new NativeHandle(this, Native.linkerNew(), Native::linkerFree, "Linker");
    }

    /**
     * Bind {@code fn} to {@code qualifiedName} (for example {@code host.lookup}).
     *
     * @throws MorrowException with {@link Status#LINK} when the name is already bound
     */
    public Linker bind(String qualifiedName, HostFunction fn) {
        Objects.requireNonNull(fn, "fn");
        defer(qualifiedName);
        hosts.put(qualifiedName, new Binding.Sync(fn));
        return this;
    }

    /**
     * Bind an asynchronous {@code fn} to {@code qualifiedName}.
     *
     * @throws MorrowException with {@link Status#LINK} when the name is already bound
     */
    public Linker bindAsync(String qualifiedName, AsyncHostFunction fn) {
        Objects.requireNonNull(fn, "fn");
        defer(qualifiedName);
        hosts.put(qualifiedName, new Binding.Async(fn));
        return this;
    }

    /**
     * Declare {@code qualifiedName} deferred without a Java function. A stepped run stops with
     * {@link StepResult.HostCall} when the program calls it; a driven run fails the call with a
     * {@code HostError} trap.
     */
    public Linker defer(String qualifiedName) {
        try (Arena arena = Arena.ofConfined()) {
            Status.check(
                    Native.linkerDefer(handle.get(), Native.str(arena, qualifiedName)), "defer " + qualifiedName);
            return this;
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Link {@code program} against the declared externs.
     *
     * @throws MorrowException with {@link Status#LINK} when an extern is unbound
     */
    public Instance instantiate(Program program) {
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            Status.check(Native.linkerInstantiate(handle.get(), program.ptr(), out), "instantiate");
            return new Instance(out.get(ADDRESS, 0), Map.copyOf(hosts));
        } finally {
            Reference.reachabilityFence(this);
            Reference.reachabilityFence(program);
        }
    }

    /** Free the linker. Instances created from it stay valid. Idempotent. */
    @Override
    public void close() {
        handle.close();
    }
}
