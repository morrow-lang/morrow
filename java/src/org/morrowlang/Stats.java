package org.morrowlang;

/**
 * Deterministic resource counters of one run ({@code morrow_stats}).
 *
 * @param fuelUsed fuel consumed
 * @param memPeak peak memory in bytes
 */
public record Stats(long fuelUsed, long memPeak) {}
