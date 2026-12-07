using System;
using System.Runtime.InteropServices;

namespace Morrow;

// Only these owners free native roots. Borrowed children stay inside the scope
// of their root owner or VM lease.
internal sealed class OwnedHandle : SafeHandle
{
    private readonly Action<IntPtr> release;

    internal OwnedHandle(IntPtr pointer, Action<IntPtr> release) : base(IntPtr.Zero, true)
    {
        this.release = release;
        SetHandle(pointer);
    }

    public override bool IsInvalid => handle == IntPtr.Zero;

    protected override bool ReleaseHandle()
    {
        release(handle);
        return true;
    }

    internal IntPtr RequiredPointer => !IsInvalid ? handle :
        throw new MorrowException(MorrowStatus.Internal, "Morrow returned an empty handle.");

    internal HandleLease Borrow() => new(this);
}

// Pin the safe handle across the entire operation, including reads of borrowed
// native slices. The P/Invoke signatures themselves only use blittable types.
internal readonly ref struct HandleLease
{
    private readonly OwnedHandle owner;
    internal IntPtr Pointer { get; }

    internal HandleLease(OwnedHandle owner)
    {
        bool acquired = false;
        owner.DangerousAddRef(ref acquired);
        this.owner = owner;
        Pointer = owner.DangerousGetHandle();
    }

    public void Dispose() => owner.DangerousRelease();
}

internal static class Outputs
{
    internal static OwnedHandle Require(OwnedHandle handle)
    {
        if (!handle.IsInvalid)
            return handle;

        handle.Dispose();
        throw new MorrowException(MorrowStatus.Internal, "Morrow returned an empty handle.");
    }

    internal static unsafe string Json(MorrowStatus status, IntPtr buffer, bool flightRecorder = false)
    {
        using var owner = new OwnedHandle(buffer, Native.morrow_buffer_free);
        MorrowException.Check(status, flightRecorder);
        return Native.morrow_buffer_bytes(owner.RequiredPointer).Text;
    }
}
