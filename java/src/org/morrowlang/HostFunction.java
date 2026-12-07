package org.morrowlang;

import java.util.List;

/**
 * A synchronous host function bound with {@link Linker#bind(String, HostFunction)}.
 *
 * <p>It runs on the thread that drives the VM, outside any native frame, so blocking I/O on a
 * virtual thread unmounts normally. Throw {@link HostCallException} to fail the call with a
 * {@code HostError} trap; any other exception cancels the run and propagates. Returning {@code
 * null} replies {@link MorrowValue#UNIT}.
 */
@FunctionalInterface
public interface HostFunction {
    MorrowValue apply(List<MorrowValue> args) throws Exception;
}
