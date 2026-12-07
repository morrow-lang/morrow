package org.morrowlang;

import java.util.List;
import java.util.concurrent.CompletableFuture;

/**
 * An asynchronous host function bound with {@link Linker#bindAsync(String, AsyncHostFunction)}.
 *
 * <p>The run waits for the future without holding a thread. Complete it exceptionally with
 * {@link HostCallException} to fail the call with a {@code HostError} trap; any other failure
 * cancels the run and propagates. A run driven synchronously joins the future.
 *
 * <p>{@code apply} should start the work and return promptly: it runs while the VM's lock is
 * held, so a concurrent cancel always reaches the returned future.
 */
@FunctionalInterface
public interface AsyncHostFunction {
    CompletableFuture<MorrowValue> apply(List<MorrowValue> args);
}
