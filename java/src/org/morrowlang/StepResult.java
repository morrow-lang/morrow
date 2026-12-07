package org.morrowlang;

import java.util.List;
import java.util.Objects;

/** The result of one {@link Vm#resume(long)} slice. */
public sealed interface StepResult {
    /** The run used its slice of fuel and can be resumed. */
    record Yielded() implements StepResult {}

    /**
     * The run called a deferred extern. Answer with {@link Vm#provide(MorrowValue)} or {@link
     * Vm#provideError(String)}, then resume.
     *
     * @param name the qualified extern name, for example {@code host.lookup}
     * @param args the call's arguments
     */
    record HostCall(String name, List<MorrowValue> args) implements StepResult {
        public HostCall {
            Objects.requireNonNull(name, "name");
            args = List.copyOf(args);
        }
    }

    /**
     * The run finished.
     *
     * @param value the export's return value
     * @param stats fuel and peak memory of the whole run
     */
    record Done(MorrowValue value, Stats stats) implements StepResult {
        public Done {
            Objects.requireNonNull(value, "value");
            Objects.requireNonNull(stats, "stats");
        }
    }
}
