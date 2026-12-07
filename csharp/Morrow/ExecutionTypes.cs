using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

namespace Morrow;

[StructLayout(LayoutKind.Sequential)]
public readonly struct MorrowLimits
{
    public readonly ulong Fuel;
    public readonly ulong MemoryBytes;
    public readonly uint CallDepth;

    public MorrowLimits(ulong fuel, ulong memoryBytes, uint callDepth)
    {
        Fuel = fuel;
        MemoryBytes = memoryBytes;
        CallDepth = callDepth;
    }

    public static MorrowLimits Default => new(100_000, 1024 * 1024, 64);
}

[StructLayout(LayoutKind.Sequential)]
public readonly struct MorrowStats
{
    public readonly ulong FuelUsed;
    public readonly ulong MemPeak;
}

public readonly struct MorrowOutcome
{
    public MorrowValue Value { get; }
    public MorrowStats Stats { get; }

    internal MorrowOutcome(MorrowValue value, MorrowStats stats)
    {
        Value = value;
        Stats = stats;
    }
}

public enum StepKind
{
    Done = 0,
    Yielded = 1,
    HostCall = 2,
}

public sealed class MorrowHostCall
{
    public string Name { get; }
    public IReadOnlyList<MorrowValue> Arguments { get; }

    internal MorrowHostCall(string name, MorrowValue[] arguments)
    {
        Name = name;
        Arguments = Array.AsReadOnly(arguments);
    }
}

public sealed class StepResult
{
    public StepKind Kind { get; }
    public MorrowHostCall HostCall => hostCall ??
        throw new InvalidOperationException("The step is not waiting for a host reply.");
    public MorrowOutcome Outcome => Kind == StepKind.Done ? outcome :
        throw new InvalidOperationException("The step has not finished.");

    private readonly MorrowHostCall? hostCall;
    private readonly MorrowOutcome outcome;

    internal static StepResult Yielded { get; } = new(StepKind.Yielded);
    internal StepResult(MorrowOutcome outcome) : this(StepKind.Done) => this.outcome = outcome;
    internal StepResult(MorrowHostCall hostCall) : this(StepKind.HostCall) => this.hostCall = hostCall;
    private StepResult(StepKind kind) => Kind = kind;
}
