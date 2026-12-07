package org.morrowlang;

/**
 * Throw this from a {@link HostFunction} (or complete an {@link AsyncHostFunction}'s future
 * with it) to fail the call with a {@code HostError} trap carrying the message.
 *
 * <p>Any other exception from a host function cancels the run and propagates to the caller.
 */
public final class HostCallException extends MorrowException {
    private static final long serialVersionUID = 1L;

    public HostCallException(String message) {
        super(Status.TRAP, message);
    }
}
