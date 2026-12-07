package org.morrowlang;

import java.lang.foreign.MemorySegment;
import java.lang.ref.Cleaner;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Consumer;

/**
 * Owns one C handle. {@link #close()} frees it exactly once; a {@link Cleaner} frees it if the
 * owning wrapper becomes unreachable without being closed.
 */
final class NativeHandle {
    private static final Cleaner CLEANER = Cleaner.create();

    private static final class State implements Runnable {
        private final AtomicReference<MemorySegment> ptr;
        private final Consumer<MemorySegment> free;

        State(MemorySegment ptr, Consumer<MemorySegment> free) {
            this.ptr = new AtomicReference<>(ptr);
            this.free = free;
        }

        @Override
        public void run() {
            MemorySegment p = ptr.getAndSet(null);
            if (p != null) {
                free.accept(p);
            }
        }
    }

    private final State state;
    private final Cleaner.Cleanable cleanable;
    private final String what;

    /**
     * @param owner the wrapper whose reachability bounds the handle; never referenced by the
     *     cleanup action
     */
    NativeHandle(Object owner, MemorySegment ptr, Consumer<MemorySegment> free, String what) {
        if (ptr == null || Native.isNull(ptr)) {
            throw new MorrowException(Status.INTERNAL, what + ": allocation failed");
        }
        this.state = new State(ptr, free);
        this.cleanable = CLEANER.register(owner, state);
        this.what = what;
    }

    /** The live pointer. */
    MemorySegment get() {
        MemorySegment p = state.ptr.get();
        if (p == null) {
            throw new MorrowException(Status.INVALID_ARG, what + " is closed");
        }
        return p;
    }

    boolean isClosed() {
        return state.ptr.get() == null;
    }

    /** Free the handle. Idempotent. */
    void close() {
        cleanable.clean();
    }
}
