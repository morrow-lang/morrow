package org.morrowlang;

import static java.lang.foreign.ValueLayout.ADDRESS;
import static java.lang.foreign.ValueLayout.JAVA_INT;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.ref.Reference;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.CancellationException;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Executor;
import java.util.concurrent.Future;
import java.util.concurrent.locks.ReentrantLock;

/**
 * A reusable virtual machine ({@code morrow_vm}) with at most one active run.
 *
 * <p>Every native call on a VM is serialized by an internal lock, so {@link #cancel()} may be
 * called from any thread. Native slices are bounded by the slice fuel and host functions run
 * outside native frames, so a VM driven on a virtual thread never pins its carrier during
 * host I/O.
 */
public final class Vm implements AutoCloseable {
    /** Runs each task on a new virtual thread. */
    static final Executor VIRTUAL_THREADS = task -> Thread.ofVirtual().name("morrow-vm").start(task);

    private final NativeHandle handle;
    private final ReentrantLock lock = new ReentrantLock();

    public Vm() {
        Native.ensureLoaded();
        this.handle = new NativeHandle(this, Native.vmNew(), Native::vmFree, "Vm");
    }

    // -------------------------------------------------------------------------------------
    // Raw stepped API
    // -------------------------------------------------------------------------------------

    /** {@link #start(Instance, String, List, Limits)} with library default limits. */
    public void start(Instance instance, String exportName, MorrowValue... args) {
        start(instance, exportName, List.of(args), null);
    }

    /**
     * Begin a stepped run without executing any instruction. The fuel limit covers the whole
     * run; {@code limits} may be {@code null} for the library defaults.
     *
     * @throws MorrowException with {@link Status#REENTRANT} while another run is active, or
     *     {@link Status#NOT_FOUND} for an unknown export
     * @throws TrapException when the arguments do not match the export's signature
     */
    public void start(Instance instance, String exportName, List<MorrowValue> args, Limits limits) {
        Objects.requireNonNull(instance, "instance");
        lock.lock();
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment name = Native.str(arena, exportName);
            MemorySegment cLimits = MemorySegment.NULL;
            if (limits != null) {
                cLimits = arena.allocate(Native.MORROW_LIMITS);
                cLimits.set(JAVA_LONG, 0, limits.fuel());
                cLimits.set(JAVA_LONG, 8, limits.memoryBytes());
                cLimits.set(JAVA_INT, 16, limits.callDepth());
            }
            MemorySegment outTrap = arena.allocate(ADDRESS);
            List<MemorySegment> owned = Values.args(args);
            int status;
            try {
                status = Native.vmStart(
                        handle.get(),
                        instance.ptr(),
                        name,
                        Values.array(arena, owned),
                        owned.size(),
                        cLimits,
                        outTrap);
            } finally {
                Values.freeAll(owned);
            }
            throwTrap(status, outTrap);
            Status.check(status, "start " + exportName);
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
            Reference.reachabilityFence(instance);
        }
    }

    /** {@link #resume(long)} with {@link Morrow#UNLIMITED_SLICE}. */
    public StepResult resume() {
        return resume(Morrow.UNLIMITED_SLICE);
    }

    /**
     * Run until the run finishes, calls a deferred extern, or has used at least {@code
     * sliceFuel} fuel in this slice ({@code sliceFuel} is an unsigned 64-bit value).
     *
     * @throws TrapException when the run traps, including a trap caused by the previous provide
     * @throws MorrowException with {@link Status#INVALID_ARG} without an active run, or while a
     *     host call is pending
     */
    public StepResult resume(long sliceFuel) {
        lock.lock();
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment kind = arena.allocate(JAVA_INT);
            MemorySegment result = arena.allocate(ADDRESS);
            MemorySegment trap = arena.allocate(ADDRESS);
            MemorySegment stats = arena.allocate(Native.MORROW_STATS);
            int status = Native.vmResume(handle.get(), sliceFuel, kind, result, trap, stats);
            throwTrap(status, trap);
            MemorySegment value = result.get(ADDRESS, 0);
            if (status != Native.OK) {
                if (!Native.isNull(value)) {
                    Native.valueFree(value);
                }
                Status.check(status, "resume");
            }
            return switch (kind.get(JAVA_INT, 0)) {
                case Native.STEP_DONE ->
                        new StepResult.Done(
                                Values.take(value), new Stats(stats.get(JAVA_LONG, 0), stats.get(JAVA_LONG, 8)));
                case Native.STEP_YIELDED -> new StepResult.Yielded();
                case Native.STEP_HOST_CALL -> pendingCall();
                default -> throw new MorrowException(Status.INTERNAL, "unknown step kind " + kind.get(JAVA_INT, 0));
            };
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Copy the pending deferred call out of the VM.
     *
     * @throws MorrowException with {@link Status#INVALID_ARG} when no call is pending
     */
    @SuppressWarnings("restricted") // reinterpret: the C ABI returns argc borrowed pointers
    public StepResult.HostCall pendingCall() {
        lock.lock();
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment name = arena.allocate(Native.MORROW_STR);
            MemorySegment args = arena.allocate(ADDRESS);
            MemorySegment argc = arena.allocate(JAVA_LONG);
            Status.check(Native.vmPendingCall(handle.get(), name, args, argc), "pending call");
            long n = argc.get(JAVA_LONG, 0);
            List<MorrowValue> values = new ArrayList<>();
            if (n > 0) {
                MemorySegment array = args.get(ADDRESS, 0).reinterpret(n * ADDRESS.byteSize());
                for (long i = 0; i < n; i++) {
                    values.add(Values.fromNative(array.getAtIndex(ADDRESS, i)));
                }
            }
            return new StepResult.HostCall(Native.string(name), values);
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
        }
    }

    /** {@link #provide(MorrowValue, long)} without extra host fuel. */
    public boolean provide(MorrowValue reply) {
        return provide(reply, 0);
    }

    /**
     * Answer the pending call with {@code reply}, charging {@code hostFuel} to the run.
     *
     * @return {@code false} when the reply made the run trap (for example a reply of the wrong
     *     type); the next {@link #resume(long)} throws the trap
     */
    public boolean provide(MorrowValue reply, long hostFuel) {
        Objects.requireNonNull(reply, "reply");
        lock.lock();
        try {
            MemorySegment vm = handle.get();
            // morrow_vm_provide consumes the reply even when it fails.
            int status = Native.vmProvide(vm, Values.toNative(reply), hostFuel);
            if (status == Native.ERR_TRAP) {
                return false;
            }
            Status.check(status, "provide");
            return true;
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Fail the pending call with a {@code HostError} trap carrying {@code message}.
     *
     * @return {@code false}; the next {@link #resume(long)} throws the trap
     */
    public boolean provideError(String message) {
        lock.lock();
        try (Arena arena = Arena.ofConfined()) {
            int status = Native.vmProvideError(handle.get(), Native.str(arena, message));
            if (status == Native.ERR_TRAP) {
                return false;
            }
            Status.check(status, "provide error");
            return true;
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Abandon the active run, if any. The VM is idle afterwards. Safe from any thread: it waits
     * for an in-flight slice to end.
     */
    public void cancel() {
        lock.lock();
        try {
            if (!handle.isClosed()) {
                Native.vmCancel(handle.get());
            }
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
        }
    }

    /** Enable or disable flight recording for subsequent runs on this VM. */
    public void setRecording(boolean enabled) {
        lock.lock();
        try {
            Status.check(Native.vmSetRecording(handle.get(), enabled), "set recording");
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Take the most recent completed transcript JSON, or {@code null} when no recording is
     * available.
     */
    public String takeTranscriptJson() {
        lock.lock();
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment out = arena.allocate(ADDRESS);
            int status = Native.vmTakeTranscriptJson(handle.get(), out);
            if (status == Status.NOT_FOUND.code()) {
                return null;
            }
            Status.check(status, "take transcript json");
            return new String(Native.takeBuffer(out.get(ADDRESS, 0)), StandardCharsets.UTF_8);
        } finally {
            lock.unlock();
            Reference.reachabilityFence(this);
        }
    }

    private static void throwTrap(int status, MemorySegment outTrap) {
        MemorySegment trap = outTrap.get(ADDRESS, 0);
        if (Native.isNull(trap)) {
            return;
        }
        TrapException e = Values.takeTrap(trap);
        if (status == Native.ERR_TRAP) {
            throw e;
        }
    }

    // -------------------------------------------------------------------------------------
    // Driven calls
    // -------------------------------------------------------------------------------------

    /** Run {@code exportName} to completion with library default limits. */
    public Outcome call(Instance instance, String exportName, MorrowValue... args) {
        return call(instance, exportName, List.of(args), null, Morrow.UNLIMITED_SLICE);
    }

    /** {@link #call(Instance, String, List, Limits, long)} with unlimited slices. */
    public Outcome call(Instance instance, String exportName, List<MorrowValue> args, Limits limits) {
        return call(instance, exportName, args, limits, Morrow.UNLIMITED_SLICE);
    }

    /**
     * Run {@code exportName} to completion on the calling thread, answering deferred calls
     * with the functions bound on the instance's linker. Asynchronous host functions are
     * joined. Results and stats are identical for every {@code sliceFuel}.
     *
     * @throws TrapException when the run traps
     */
    public Outcome call(Instance instance, String exportName, List<MorrowValue> args, Limits limits, long sliceFuel) {
        start(instance, exportName, args, limits);
        try {
            while (true) {
                StepResult step = resume(sliceFuel);
                switch (step) {
                    case StepResult.Done d -> {
                        return new Outcome(d.value(), d.stats());
                    }
                    case StepResult.Yielded y -> {}
                    case StepResult.HostCall c -> answerBlocking(instance, c);
                }
            }
        } catch (RuntimeException | Error e) {
            cancel();
            throw e;
        }
    }

    private void answerBlocking(Instance instance, StepResult.HostCall call) {
        Linker.Binding binding = instance.binding(call.name());
        if (binding == null) {
            provideError("no host function bound for " + call.name());
            return;
        }
        MorrowValue reply;
        try {
            reply = switch (binding) {
                case Linker.Binding.Sync s -> s.fn().apply(call.args());
                case Linker.Binding.Async a -> join(call.name(), a.fn().apply(call.args()));
            };
        } catch (HostCallException e) {
            provideError(e.getMessage());
            return;
        } catch (Exception e) {
            throw hostFailure(call.name(), e);
        }
        provide(reply == null ? MorrowValue.UNIT : reply);
    }

    private static MorrowValue join(String name, CompletableFuture<MorrowValue> future) throws Exception {
        Objects.requireNonNull(future, () -> "host function " + name + " returned a null future");
        try {
            return future.get();
        } catch (InterruptedException e) {
            future.cancel(true);
            Thread.currentThread().interrupt();
            CancellationException c = new CancellationException("interrupted while waiting for " + name);
            c.initCause(e);
            throw c;
        } catch (ExecutionException e) {
            Throwable cause = e.getCause();
            if (cause instanceof Exception ex) {
                throw ex;
            }
            if (cause instanceof Error err) {
                throw err;
            }
            throw e;
        }
    }

    static RuntimeException hostFailure(String name, Throwable t) {
        if (t instanceof RuntimeException r) {
            return r;
        }
        if (t instanceof Error e) {
            throw e;
        }
        return new MorrowException(Status.INTERNAL, "host function " + name + " failed: " + t, t);
    }

    /**
     * Run {@code exportName} asynchronously on {@code executor}, answering deferred calls with
     * the bound functions and awaiting asynchronous ones without blocking a thread. After every
     * yielded slice the run is resubmitted to the executor, giving other work a turn.
     *
     * <p>{@code future.cancel(true)} cancels the run: a pending host future is cancelled and
     * the VM is idle again once the in-flight slice (bounded by {@code sliceFuel}) ends.
     */
    public CompletableFuture<Outcome> callAsync(
            Instance instance,
            String exportName,
            List<MorrowValue> args,
            Limits limits,
            long sliceFuel,
            Executor executor) {
        return callAsync(instance, exportName, args, limits, sliceFuel, executor, false);
    }

    CompletableFuture<Outcome> callAsync(
            Instance instance,
            String exportName,
            List<MorrowValue> args,
            Limits limits,
            long sliceFuel,
            Executor executor,
            boolean closeWhenDone) {
        Objects.requireNonNull(instance, "instance");
        Objects.requireNonNull(executor, "executor");
        AsyncRun run = new AsyncRun(instance, List.copyOf(args), limits, sliceFuel, executor, closeWhenDone);
        run.submit(() -> run.begin(exportName));
        return run.result;
    }

    /** One asynchronous run. Every VM operation re-checks {@code cancelled} under the lock. */
    private final class AsyncRun {
        final CompletableFuture<Outcome> result = new CompletableFuture<>();
        private final Instance instance;
        private final List<MorrowValue> args;
        private final Limits limits;
        private final long sliceFuel;
        private final Executor executor;
        private volatile boolean cancelled;
        private volatile boolean started;
        private volatile Future<?> pendingHost;

        AsyncRun(
                Instance instance,
                List<MorrowValue> args,
                Limits limits,
                long sliceFuel,
                Executor executor,
                boolean closeWhenDone) {
            this.instance = instance;
            this.args = args;
            this.limits = limits;
            this.sliceFuel = sliceFuel;
            this.executor = executor;
            result.whenComplete((value, error) -> {
                if (result.isCancelled()) {
                    onCancel();
                }
                if (closeWhenDone) {
                    close();
                }
            });
        }

        void submit(Runnable task) {
            try {
                executor.execute(() -> {
                    try {
                        task.run();
                    } catch (Throwable t) {
                        fail(t);
                    }
                });
            } catch (Throwable t) {
                fail(t);
            }
        }

        void begin(String exportName) {
            lock.lock();
            try {
                if (cancelled) {
                    return;
                }
                start(instance, exportName, args, limits);
                started = true;
            } finally {
                lock.unlock();
            }
            drive();
        }

        private void drive() {
            while (true) {
                StepResult step;
                lock.lock();
                try {
                    if (cancelled) {
                        return;
                    }
                    step = resume(sliceFuel);
                } finally {
                    lock.unlock();
                }
                switch (step) {
                    case StepResult.Done d -> {
                        result.complete(new Outcome(d.value(), d.stats()));
                        return;
                    }
                    case StepResult.Yielded y -> {
                        submit(this::drive);
                        return;
                    }
                    case StepResult.HostCall c -> {
                        if (!dispatch(c)) {
                            return;
                        }
                    }
                }
            }
        }

        /** Answer {@code call}; returns {@code false} when the answer arrives later. */
        private boolean dispatch(StepResult.HostCall call) {
            Linker.Binding binding = instance.binding(call.name());
            if (binding == null) {
                return reply(null, new HostCallException("no host function bound for " + call.name()), call.name());
            }
            switch (binding) {
                case Linker.Binding.Sync s -> {
                    MorrowValue value;
                    try {
                        value = s.fn().apply(call.args());
                    } catch (Exception e) {
                        return reply(null, e, call.name());
                    }
                    return reply(value, null, call.name());
                }
                case Linker.Binding.Async a -> {
                    // Start the host work and record its future under the lock, so a concurrent
                    // cancel either prevents the call or sees the future and cancels it.
                    CompletableFuture<MorrowValue> future;
                    lock.lock();
                    try {
                        if (cancelled) {
                            return false;
                        }
                        future = a.fn().apply(call.args());
                        Objects.requireNonNull(
                                future, () -> "host function " + call.name() + " returned a null future");
                        pendingHost = future;
                    } finally {
                        lock.unlock();
                    }
                    future.whenComplete((value, error) -> submit(() -> {
                        pendingHost = null;
                        if (reply(value, error, call.name())) {
                            drive();
                        }
                    }));
                    return false;
                }
            }
        }

        /** Hand a host reply to the VM; returns {@code false} when the run is over. */
        private boolean reply(MorrowValue value, Throwable error, String name) {
            Throwable cause = error instanceof CompletionException && error.getCause() != null ? error.getCause() : error;
            lock.lock();
            try {
                if (cancelled) {
                    return false;
                }
                if (cause instanceof HostCallException e) {
                    provideError(e.getMessage());
                    return true;
                }
                if (cause != null) {
                    fail(hostFailure(name, cause));
                    return false;
                }
                provide(value == null ? MorrowValue.UNIT : value);
                return true;
            } finally {
                lock.unlock();
            }
        }

        private void fail(Throwable t) {
            if (result.isDone()) {
                return;
            }
            lock.lock();
            try {
                if (started && !cancelled && !handle.isClosed()) {
                    Native.vmCancel(handle.get());
                }
            } catch (RuntimeException ignored) {
                // The run is being failed anyway; report the original error.
            } finally {
                lock.unlock();
            }
            result.completeExceptionally(t);
        }

        private void onCancel() {
            cancelled = true;
            lock.lock();
            try {
                Future<?> host = pendingHost;
                if (host != null) {
                    host.cancel(true);
                }
                if (started && !handle.isClosed()) {
                    Native.vmCancel(handle.get());
                }
            } finally {
                lock.unlock();
            }
        }
    }

    /** Free the VM, abandoning any active run. Idempotent. */
    @Override
    public void close() {
        lock.lock();
        try {
            handle.close();
        } finally {
            lock.unlock();
        }
    }
}
