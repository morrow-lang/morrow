using System;

namespace Morrow;

public enum MorrowStatus
{
    Ok = 0,
    InvalidArgument = 1,
    Compile = 2,
    Link = 3,
    Trap = 4,
    Type = 5,
    NotFound = 6,
    Reentrant = 7,
    BadBytecode = 8,
    Utf8 = 9,
    NonFinite = 10,
    BadState = 11,
    Checkpoint = 12,
    Internal = 255,
}

public enum MorrowTrapKind
{
    None = 0,
    OutOfFuel = 1,
    OutOfMemory = 2,
    CallDepthExceeded = 3,
    IntegerOverflow = 4,
    DivisionByZero = 5,
    FloatNotFinite = 6,
    IndexOutOfBounds = 7,
    KeyNotFound = 8,
    HostError = 9,
    HostTypeMismatch = 10,
    BadBytecode = 11,
    AssertionFailed = 12,
}

public class MorrowException : Exception
{
    public MorrowStatus Status { get; }

    public MorrowException(MorrowStatus status, string message) : base(message) => Status = status;

    internal static unsafe void Check(MorrowStatus status, bool flightRecorder = false)
    {
        if (status == MorrowStatus.Ok)
            return;

        var message = flightRecorder ? Native.morrow_last_error().Text : string.Empty;
        throw new MorrowException(status,
            message.Length == 0 ? $"Morrow returned {status}." : message);
    }
}

public sealed class MorrowCompileException : MorrowException
{
    public string DiagnosticsJson { get; }

    internal MorrowCompileException(string diagnosticsJson)
        : base(MorrowStatus.Compile, "Morrow compilation failed.") => DiagnosticsJson = diagnosticsJson;
}

public sealed class MorrowTrapException : MorrowException
{
    public MorrowTrapKind Kind { get; }
    public ulong FuelUsed { get; }
    public ulong MemPeak { get; }

    internal MorrowTrapException(MorrowTrapKind kind, string message, MorrowStats stats)
        : base(MorrowStatus.Trap, message)
    {
        Kind = kind;
        FuelUsed = stats.FuelUsed;
        MemPeak = stats.MemPeak;
    }

    internal static unsafe MorrowTrapException Read(OwnedHandle trap)
    {
        var pointer = trap.RequiredPointer;
        return new MorrowTrapException(Native.morrow_trap_kind_get(pointer),
            Native.morrow_trap_message(pointer).Text, Native.morrow_trap_stats(pointer));
    }
}

/// <summary>Throw from a host handler to return a HostError trap to the guest.</summary>
public sealed class MorrowHostException : Exception
{
    public MorrowHostException(string message) : base(message) { }
}
