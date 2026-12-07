using System;
using System.Collections.Generic;
using System.Threading;
using System.Threading.Tasks;

namespace Morrow;

internal sealed class Execution
{
    internal readonly Instance Instance;
    internal readonly bool Automatic;

    internal Execution(Instance instance, bool automatic)
    {
        Instance = instance;
        Automatic = automatic;
    }
}

public sealed class Instance : IDisposable
{
    private readonly OwnedHandle handle;
    private readonly IReadOnlyDictionary<string, HostBinding> bindings;

    internal Instance(OwnedHandle handle, IReadOnlyDictionary<string, HostBinding> bindings)
    {
        this.handle = handle;
        this.bindings = bindings;
    }

    public MorrowOutcome Call(Vm vm, string export, IReadOnlyList<MorrowValue>? args = null,
        MorrowLimits? limits = null, ulong sliceFuel = 10_000)
    {
        var run = Begin(vm, export, args, limits, automatic: true);
        try
        {
            while (true)
            {
                var step = Advance(vm, run, sliceFuel);
                if (step.Kind == StepKind.Done)
                    return step.Outcome;
                if (step.Kind == StepKind.HostCall)
                {
                    var call = step.HostCall;
                    MorrowValue reply;
                    try
                    {
                        bindings.TryGetValue(call.Name, out var binding);
                        if (binding.Async is not null)
                            throw new InvalidOperationException($"Host function '{call.Name}' requires CallAsync.");
                        reply = InvokeSync(binding, call);
                    }
                    catch (MorrowHostException error)
                    {
                        Fail(vm, run, error.Message);
                        throw;
                    }
                    Reply(vm, run, reply);
                }
            }
        }
        finally
        {
            CancelIfActive(vm, run);
        }
    }

    public async Task<MorrowOutcome> CallAsync(Vm vm, string export, IReadOnlyList<MorrowValue>? args = null,
        MorrowLimits? limits = null, ulong sliceFuel = 1_000, CancellationToken ct = default)
    {
        ct.ThrowIfCancellationRequested();
        var run = Begin(vm, export, args, limits, automatic: true);
        try
        {
            while (true)
            {
                ct.ThrowIfCancellationRequested();
                var step = Advance(vm, run, sliceFuel);
                if (step.Kind == StepKind.Done)
                    return step.Outcome;
                if (step.Kind == StepKind.HostCall)
                {
                    var call = step.HostCall;
                    MorrowValue reply;
                    try
                    {
                        bindings.TryGetValue(call.Name, out var binding);
                        reply = binding.Async is null ? InvokeSync(binding, call) :
                            await AwaitHost(binding.Async(call.Arguments, ct), ct);
                    }
                    catch (MorrowHostException error)
                    {
                        ct.ThrowIfCancellationRequested();
                        Fail(vm, run, error.Message);
                        throw;
                    }
                    ct.ThrowIfCancellationRequested();
                    Reply(vm, run, reply);
                }
                await Task.Yield();
            }
        }
        finally
        {
            CancelIfActive(vm, run);
        }
    }

    private static MorrowValue InvokeSync(HostBinding binding, MorrowHostCall call) =>
        binding.Sync is { } handler ? handler(call.Arguments) :
            throw new MorrowHostException($"No host handler is bound for '{call.Name}'.");

    private static async Task<MorrowValue> AwaitHost(Task<MorrowValue> reply, CancellationToken ct)
    {
        if (ct.CanBeCanceled && !reply.IsCompleted)
        {
            var canceled = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
            using (ct.Register(() => canceled.TrySetResult(true)))
            {
                if (await Task.WhenAny(reply, canceled.Task) != reply)
                {
                    // The host may still finish after its VM run has been canceled.
                    _ = reply.ContinueWith(static failed => { _ = failed.Exception; },
                        CancellationToken.None, TaskContinuationOptions.OnlyOnFaulted |
                        TaskContinuationOptions.ExecuteSynchronously, TaskScheduler.Default);
                    ct.ThrowIfCancellationRequested();
                }
            }
        }
        return await reply;
    }

    /// <summary>Start a raw run. Call Resume to execute the first slice.</summary>
    public StepResult Start(Vm vm, string export, IReadOnlyList<MorrowValue>? args = null,
        MorrowLimits? limits = null)
    {
        Begin(vm, export, args, limits, automatic: false);
        return StepResult.Yielded;
    }

    public StepResult Resume(Vm vm, ulong sliceFuel = 1_000)
    {
        lock (vm.Gate)
        {
            RequireRawRun(vm);
            return ResumeLocked(vm, sliceFuel);
        }
    }

    public StepResult Provide(Vm vm, MorrowValue reply, ulong hostFuel = 0)
    {
        lock (vm.Gate)
        {
            RequireRawRun(vm);
            return ProvideLocked(vm, reply, hostFuel);
        }
    }

    /// <summary>Fail the pending host call and throw the resulting MorrowTrapException.</summary>
    public StepResult ProvideError(Vm vm, string message)
    {
        lock (vm.Gate)
        {
            RequireRawRun(vm);
            return ProvideErrorLocked(vm, message);
        }
    }

    public void Cancel(Vm vm)
    {
        lock (vm.Gate)
        {
            if (vm.Active is null)
                return;
            RequireRawRun(vm);
            CancelLocked(vm);
        }
    }

    private unsafe Execution Begin(Vm vm, string export, IReadOnlyList<MorrowValue>? args,
        MorrowLimits? limits, bool automatic)
    {
        if (vm is null)
            throw new ArgumentNullException(nameof(vm));

        var bytes = Native.Encode(export);
        // IReadOnlyList is caller-supplied. Copy its contents before entering the VM lock.
        using var values = new NativeArguments(args ?? Array.Empty<MorrowValue>());
        var run = new Execution(this, automatic);
        lock (vm.Gate)
        {
            if (vm.Active is not null)
                throw new MorrowException(MorrowStatus.Reentrant, "The VM already has an active run.");

            using var vmLease = vm.Borrow();
            using var instance = handle.Borrow();
            var budget = limits ?? MorrowLimits.Default;
            fixed (byte* name = bytes)
            fixed (IntPtr* pointers = values.Pointers)
            {
                var status = Native.morrow_vm_start(vmLease.Pointer, instance.Pointer,
                    new Native.Slice(name, bytes.Length), pointers, (nuint)values.Pointers.Length,
                    in budget, out var trap);
                using var trapHandle = new OwnedHandle(trap, Native.morrow_trap_free);
                if (status == MorrowStatus.Trap)
                    throw MorrowTrapException.Read(trapHandle);
                MorrowException.Check(status);
                vm.Active = run;
            }
            return run;
        }
    }

    private StepResult Advance(Vm vm, Execution run, ulong sliceFuel)
    {
        lock (vm.Gate)
        {
            RequireRun(vm, run);
            return ResumeLocked(vm, sliceFuel);
        }
    }

    private static unsafe StepResult ResumeLocked(Vm vm, ulong sliceFuel)
    {
        using var lease = vm.Borrow();
        var status = Native.morrow_vm_resume(lease.Pointer, sliceFuel,
            out var kind, out var result, out var trap, out var stats);
        using var resultHandle = new OwnedHandle(result, Native.morrow_value_free);
        using var trapHandle = new OwnedHandle(trap, Native.morrow_trap_free);
        if (status == MorrowStatus.Trap)
        {
            vm.Active = null;
            throw MorrowTrapException.Read(trapHandle);
        }
        MorrowException.Check(status);

        switch (kind)
        {
            case StepKind.Done:
                vm.Active = null;
                return new StepResult(new MorrowOutcome(NativeValues.Read(resultHandle.RequiredPointer), stats));
            case StepKind.Yielded:
                return StepResult.Yielded;
            case StepKind.HostCall:
                try
                {
                    MorrowException.Check(Native.morrow_vm_pending_call(lease.Pointer, out var name,
                        out var args, out var count));
                    var values = new MorrowValue[checked((int)count)];
                    for (int i = 0; i < values.Length; i++)
                        values[i] = NativeValues.Read(args[i]);
                    return new StepResult(new MorrowHostCall(name.Text, values));
                }
                catch
                {
                    CancelLocked(vm);
                    throw;
                }
            default:
                CancelLocked(vm);
                throw new MorrowException(MorrowStatus.Internal, $"Morrow returned an unknown step kind {kind}.");
        }
    }

    private static void Reply(Vm vm, Execution run, MorrowValue value)
    {
        lock (vm.Gate)
        {
            RequireRun(vm, run);
            ProvideLocked(vm, value, 0);
        }
    }

    private static void Fail(Vm vm, Execution run, string message)
    {
        lock (vm.Gate)
        {
            RequireRun(vm, run);
            ProvideErrorLocked(vm, message);
        }
    }

    private static StepResult ProvideLocked(Vm vm, MorrowValue reply, ulong hostFuel)
    {
        using var lease = vm.Borrow();
        using var value = NativeValues.Write(reply);
        var status = Native.morrow_vm_provide(lease.Pointer, value.RequiredPointer, hostFuel);
        value.SetHandleAsInvalid();
        return FinishProvide(vm, status);
    }

    private static unsafe StepResult ProvideErrorLocked(Vm vm, string message)
    {
        var bytes = Native.Encode(message);
        using var lease = vm.Borrow();
        fixed (byte* pointer = bytes)
            return FinishProvide(vm, Native.morrow_vm_provide_error(lease.Pointer, new Native.Slice(pointer, bytes.Length)));
    }

    private static StepResult FinishProvide(Vm vm, MorrowStatus status)
    {
        // The native API publishes the trap details on the next resume.
        if (status == MorrowStatus.Trap)
            return ResumeLocked(vm, 0);
        MorrowException.Check(status);
        return StepResult.Yielded;
    }

    private void RequireRawRun(Vm vm)
    {
        if (vm.Active is not { Automatic: false } run || run.Instance != this)
            throw new MorrowException(MorrowStatus.BadState, "This instance has no raw run on the VM.");
    }

    private static void RequireRun(Vm vm, Execution run)
    {
        if (vm.Active != run)
            throw new MorrowException(MorrowStatus.BadState, "The VM run has ended.");
    }

    private static void CancelIfActive(Vm vm, Execution run)
    {
        lock (vm.Gate)
        {
            if (vm.Active == run)
                CancelLocked(vm);
        }
    }

    private static void CancelLocked(Vm vm)
    {
        using var lease = vm.Borrow();
        Native.morrow_vm_cancel(lease.Pointer);
        vm.Active = null;
    }

    public void Dispose() => handle.Dispose();
}
