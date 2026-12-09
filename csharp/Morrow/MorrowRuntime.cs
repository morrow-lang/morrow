using System;
using System.Collections.Generic;
using System.Threading;
using System.Threading.Tasks;

namespace Morrow;

public static class MorrowRuntime
{
    public static uint AbiVersion => Native.morrow_abi_version();
}

public sealed class SourceSet : IDisposable
{
    private readonly OwnedHandle handle =
        Outputs.Require(new OwnedHandle(Native.morrow_sources_new(), Native.morrow_sources_free));
    private readonly object gate = new();

    public unsafe void Add(string name, string text)
    {
        var nameBytes = Native.Encode(name);
        var textBytes = Native.Encode(text);
        lock (gate)
        {
            using var sources = handle.Borrow();
            fixed (byte* namePointer = nameBytes)
            fixed (byte* textPointer = textBytes)
                MorrowException.Check(Native.morrow_sources_add(sources.Pointer,
                    new Native.Slice(namePointer, nameBytes.Length), new Native.Slice(textPointer, textBytes.Length)));
        }
    }

    public unsafe Program Compile(string root)
    {
        var bytes = Native.Encode(root);
        lock (gate)
        {
            using var sources = handle.Borrow();
            fixed (byte* pointer = bytes)
            {
                var status = Native.morrow_compile(sources.Pointer, new Native.Slice(pointer, bytes.Length),
                    out var program, out var diagnostics);
                using var diagnosticHandle = new OwnedHandle(diagnostics, Native.morrow_diagnostics_free);
                if (status == MorrowStatus.Compile)
                {
                    var json = Native.morrow_diagnostics_json(diagnosticHandle.RequiredPointer).Text;
                    throw new MorrowCompileException(json);
                }
                return Program.FromNative(status, program);
            }
        }
    }

    public void Dispose() => handle.Dispose();
}

public sealed class Program : IDisposable
{
    private readonly OwnedHandle handle;

    private Program(OwnedHandle handle) => this.handle = handle;

    internal static Program FromNative(MorrowStatus status, IntPtr pointer)
    {
        var handle = new OwnedHandle(pointer, Native.morrow_program_free);
        try
        {
            MorrowException.Check(status);
            return new Program(Outputs.Require(handle));
        }
        catch
        {
            handle.Dispose();
            throw;
        }
    }

    internal HandleLease Borrow() => handle.Borrow();

    public static unsafe Program Load(ReadOnlySpan<byte> bytecode)
    {
        fixed (byte* bytes = bytecode)
            return FromNative(Native.morrow_program_load(bytes, (nuint)bytecode.Length, out var program), program);
    }

    public unsafe byte[] Encode()
    {
        using var program = Borrow();
        var status = Native.morrow_program_encode(program.Pointer, out var buffer);
        using var owner = new OwnedHandle(buffer, Native.morrow_buffer_free);
        MorrowException.Check(status);
        return Native.morrow_buffer_bytes(owner.RequiredPointer).Bytes.ToArray();
    }

    public string SchemaJson()
    {
        using var program = Borrow();
        return Outputs.Json(Native.morrow_program_schema_json(program.Pointer, out var buffer), buffer);
    }

    public unsafe string ExportReachesJson(string export)
    {
        var bytes = Native.Encode(export);
        using var program = Borrow();
        fixed (byte* pointer = bytes)
            return Outputs.Json(Native.morrow_program_reaches_json(program.Pointer,
                new Native.Slice(pointer, bytes.Length), out var buffer), buffer);
    }

    /// <summary>
    /// Check the program against a <c>morrow bindgen</c> contract manifest (its <c>ContractJson</c>).
    /// Throws a <see cref="MorrowException"/> with status <see cref="MorrowStatus.Link"/> naming the
    /// first violation, or <see cref="MorrowStatus.InvalidArgument"/> for a malformed manifest.
    /// </summary>
    public unsafe void VerifyContract(string contractJson)
    {
        var bytes = Native.Encode(contractJson ?? throw new ArgumentNullException(nameof(contractJson)));
        using var program = Borrow();
        fixed (byte* pointer = bytes)
            MorrowException.Check(Native.morrow_program_verify_contract_json(program.Pointer,
                new Native.Slice(pointer, bytes.Length)), flightRecorder: true);
    }

    public unsafe string ReplayJson(string transcriptJson)
    {
        var bytes = Native.Encode(transcriptJson);
        using var program = Borrow();
        fixed (byte* pointer = bytes)
            return Outputs.Json(Native.morrow_replay_json(program.Pointer,
                new Native.Slice(pointer, bytes.Length), out var report), report, flightRecorder: true);
    }

    public void Dispose() => handle.Dispose();
}

internal readonly struct HostBinding
{
    internal readonly Func<IReadOnlyList<MorrowValue>, MorrowValue>? Sync;
    internal readonly Func<IReadOnlyList<MorrowValue>, CancellationToken, Task<MorrowValue>>? Async;

    internal HostBinding(Func<IReadOnlyList<MorrowValue>, MorrowValue> handler)
    {
        Sync = handler;
        Async = null;
    }

    internal HostBinding(Func<IReadOnlyList<MorrowValue>, CancellationToken, Task<MorrowValue>> handler)
    {
        Sync = null;
        Async = handler;
    }
}

public sealed class Linker : IDisposable
{
    private readonly OwnedHandle handle =
        Outputs.Require(new OwnedHandle(Native.morrow_linker_new(), Native.morrow_linker_free));
    private readonly Dictionary<string, HostBinding> bindings = new(StringComparer.Ordinal);
    private readonly object gate = new();

    public void Bind(string name, Func<IReadOnlyList<MorrowValue>, MorrowValue> handler) =>
        Register(name, new HostBinding(handler ?? throw new ArgumentNullException(nameof(handler))));

    public void BindAsync(string name, Func<IReadOnlyList<MorrowValue>, CancellationToken,
        Task<MorrowValue>> handler) =>
        Register(name, new HostBinding(handler ?? throw new ArgumentNullException(nameof(handler))));

    public void Defer(string name) => Register(name, default);

    private unsafe void Register(string name, HostBinding binding)
    {
        var bytes = Native.Encode(name);
        lock (gate)
        {
            using var linker = handle.Borrow();
            if (!bindings.TryAdd(name, binding))
                throw new MorrowException(MorrowStatus.Link, $"Host function '{name}' is already registered.");

            try
            {
                fixed (byte* pointer = bytes)
                    MorrowException.Check(Native.morrow_linker_defer(linker.Pointer,
                        new Native.Slice(pointer, bytes.Length)));
            }
            catch
            {
                bindings.Remove(name);
                throw;
            }
        }
    }

    public Instance Instantiate(Program program)
    {
        if (program is null)
            throw new ArgumentNullException(nameof(program));

        lock (gate)
        {
            using var linker = handle.Borrow();
            using var compiled = program.Borrow();
            var snapshot = new Dictionary<string, HostBinding>(bindings, StringComparer.Ordinal);
            var status = Native.morrow_linker_instantiate(linker.Pointer, compiled.Pointer, out var pointer);
            var instance = new OwnedHandle(pointer, Native.morrow_instance_free);
            try
            {
                MorrowException.Check(status);
                return new Instance(Outputs.Require(instance), snapshot);
            }
            catch
            {
                instance.Dispose();
                throw;
            }
        }
    }

    public void Dispose()
    {
        lock (gate)
        {
            handle.Dispose();
            bindings.Clear();
        }
    }
}

public sealed class Vm : IDisposable
{
    private readonly OwnedHandle handle =
        Outputs.Require(new OwnedHandle(Native.morrow_vm_new(), Native.morrow_vm_free));

    internal readonly object Gate = new();
    internal Execution? Active { get; set; }
    internal HandleLease Borrow() => handle.Borrow();

    public void SetRecording(bool enabled)
    {
        lock (Gate)
        {
            using var vm = Borrow();
            MorrowException.Check(Native.morrow_vm_set_recording(vm.Pointer,
                enabled ? (byte)1 : (byte)0), flightRecorder: true);
        }
    }

    /// <summary>Take the latest recording, or return null if none is available.</summary>
    public string? TakeTranscriptJson()
    {
        lock (Gate)
        {
            using var vm = Borrow();
            var status = Native.morrow_vm_take_transcript_json(vm.Pointer, out var buffer);
            return status == MorrowStatus.NotFound ? null : Outputs.Json(status, buffer, flightRecorder: true);
        }
    }

    public void Dispose()
    {
        lock (Gate)
        {
            handle.Dispose();
            Active = null;
        }
    }
}
