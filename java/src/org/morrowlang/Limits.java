package org.morrowlang;

/**
 * Per-run resource budgets ({@code morrow_limits}). Values are unsigned C integers carried in
 * Java's signed types. {@link #DEFAULT} matches the library defaults.
 *
 * @param fuel instruction budget for the whole run
 * @param memoryBytes peak memory budget
 * @param callDepth maximum call depth
 */
public record Limits(long fuel, long memoryBytes, int callDepth) {
    /** 100,000 fuel, 1 MiB, call depth 64. */
    public static final Limits DEFAULT = new Limits(100_000L, 1024L * 1024L, 64);

    public Limits withFuel(long fuel) {
        return new Limits(fuel, memoryBytes, callDepth);
    }

    public Limits withMemoryBytes(long memoryBytes) {
        return new Limits(fuel, memoryBytes, callDepth);
    }

    public Limits withCallDepth(int callDepth) {
        return new Limits(fuel, memoryBytes, callDepth);
    }
}
