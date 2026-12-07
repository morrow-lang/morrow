package org.morrowlang;

/** A run trapped. The run has ended and the VM is idle again. */
public final class TrapException extends MorrowException {
    private static final long serialVersionUID = 1L;

    private final TrapKind kind;
    private final String trapMessage;
    private final String json;
    private final long fuelUsed;
    private final long memPeak;

    TrapException(TrapKind kind, String message, String json, long fuelUsed, long memPeak) {
        super(Status.TRAP, kind + ": " + message);
        this.kind = kind;
        this.trapMessage = message;
        this.json = json;
        this.fuelUsed = fuelUsed;
        this.memPeak = memPeak;
    }

    /** Why the run trapped. */
    public TrapKind kind() {
        return kind;
    }

    /** The trap message, for example a host error's text. */
    public String message() {
        return trapMessage;
    }

    /** The trap as JSON text, for example {@code {"trap":"OutOfFuel",...}}. */
    public String json() {
        return json;
    }

    /** Fuel used by the run up to the trap. */
    public long fuelUsed() {
        return fuelUsed;
    }

    /** Peak memory of the run up to the trap. */
    public long memPeak() {
        return memPeak;
    }

    /** {@link #fuelUsed()} and {@link #memPeak()} together. */
    public Stats stats() {
        return new Stats(fuelUsed, memPeak);
    }
}
