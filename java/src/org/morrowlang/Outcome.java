package org.morrowlang;

/**
 * A finished run: its return value and resource counters.
 *
 * @param value the export's return value
 * @param stats fuel and peak memory of the run
 */
public record Outcome(MorrowValue value, Stats stats) {}
