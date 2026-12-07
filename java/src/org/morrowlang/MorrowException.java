package org.morrowlang;

/**
 * A failed Morrow operation. Unchecked. {@link #status()} is the C status code.
 *
 * <p>Subclasses: {@link CompileException} (compilation failed, carries the diagnostics JSON),
 * {@link TrapException} (a run trapped), and {@link HostCallException} (thrown by host
 * functions to fail one call with a {@code HostError} trap).
 */
public class MorrowException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    private final Status status;

    public MorrowException(Status status, String message) {
        super(message);
        this.status = status;
    }

    public MorrowException(Status status, String message, Throwable cause) {
        super(message, cause);
        this.status = status;
    }

    /** The C status code of the failed call. */
    public Status status() {
        return status;
    }
}
