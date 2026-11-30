using System;
using System.Collections;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

public sealed class HexProofRunner : IDisposable
{
    [StructLayout(LayoutKind.Sequential)]
    struct Startup {
        public int Size;
        public IntPtr Reserved, Desktop, Title;
        public int X, Y, Width, Height, Columns, Rows, Fill, Flags;
        public short Show, ReservedLength;
        public IntPtr ReservedData, Input, Output, Error, Attributes;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct ProcessInfo { public IntPtr Process, Thread; public uint Pid, Tid; }
    [StructLayout(LayoutKind.Sequential)]
    struct Limits {
        public long ProcessTime, JobTime;
        public uint Flags;
        public UIntPtr Min, Max;
        public uint Active;
        public UIntPtr Affinity;
        public uint Priority, Scheduling;
        public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes;
        public UIntPtr ProcessMemory, JobMemory, PeakProcess, PeakJob;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Accounting {
        public long User, Kernel, PeriodUser, PeriodKernel;
        public uint Faults, Total, Active, Terminated;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Security { public int Size; public IntPtr Descriptor; public int Inherit; }
    [DllImport("kernel32", SetLastError=true)] static extern SafeFileHandle CreateJobObjectW(IntPtr attributes, IntPtr name);
    [DllImport("kernel32", SetLastError=true)] static extern bool SetInformationJobObject(SafeFileHandle job, int kind, ref Limits data, int size);
    [DllImport("kernel32", SetLastError=true)] static extern bool QueryInformationJobObject(SafeFileHandle job, int kind, out Accounting data, int size, IntPtr length);
    [DllImport("kernel32", SetLastError=true)] static extern bool QueryInformationJobObject(SafeFileHandle job, int kind, out Limits data, int size, IntPtr length);
    [DllImport("kernel32", SetLastError=true)] static extern bool TerminateJobObject(SafeFileHandle job, uint code);
    [DllImport("kernel32", SetLastError=true)] static extern bool InitializeProcThreadAttributeList(IntPtr list, int count, int flags, ref UIntPtr size);
    [DllImport("kernel32", SetLastError=true)] static extern bool UpdateProcThreadAttribute(IntPtr list, int flags, IntPtr key, IntPtr value, UIntPtr size, IntPtr previous, IntPtr length);
    [DllImport("kernel32")] static extern void DeleteProcThreadAttributeList(IntPtr list);
    [DllImport("kernel32", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)] static extern bool CreateProcessW(string exe, StringBuilder command, IntPtr processAttributes, IntPtr threadAttributes, bool inherit, uint flags, IntPtr environment, string dir, ref Startup startup, out ProcessInfo info);
    [DllImport("kernel32", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)] static extern SafeFileHandle CreateFileW(string path, uint access, int share, ref Security security, int disposition, int flags, IntPtr template);
    [DllImport("kernel32", SetLastError=true)] static extern bool IsProcessInJob(SafeFileHandle process, SafeFileHandle job, out bool member);
    [DllImport("kernel32", SetLastError=true)] static extern uint ResumeThread(SafeFileHandle thread);
    [DllImport("kernel32", SetLastError=true)] static extern bool TerminateProcess(SafeFileHandle process, uint code);
    [DllImport("kernel32", SetLastError=true)] static extern uint WaitForSingleObject(SafeFileHandle process, uint ms);
    [DllImport("kernel32", SetLastError=true)] static extern bool GetExitCodeProcess(SafeFileHandle process, out uint code);
    [DllImport("kernel32")] public static extern uint GetProcessId(SafeFileHandle process);
    [DllImport("kernel32", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)] static extern bool CreateDirectoryW(string path, IntPtr security);
    [DllImport("kernel32", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)] static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, StringBuilder path, int size, int flags);
    [DllImport("kernel32", SetLastError=true)] static extern bool K32EnumProcesses([Out] uint[] ids, int size, out int written);
    [DllImport("kernel32", SetLastError=true)] static extern SafeFileHandle OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("kernel32", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)] static extern bool QueryFullProcessImageNameW(SafeFileHandle process, int flags, StringBuilder path, ref int size);

    static void Check(bool success) { if (!success) throw new Win32Exception(Marshal.GetLastWin32Error()); }
    static SafeFileHandle Open(SafeFileHandle handle) { Check(!handle.IsInvalid); return handle; }
    static string Quote(string value) {
        if (value.Contains('\0')) throw new ArgumentException("NUL argument.");
        return "\"" + Regex.Replace(value, @"(\\*)(""|\z)", m =>
            m.Groups[1].Value + (m.Groups[2].Length == 0 ? "" : "\\") + m.Value) + "\"";
    }

    public SafeFileHandle Job { get; }
    public Stopwatch Clock { get; } = Stopwatch.StartNew();
    public long Overall { get; }
    public List<string> Trace { get; } = new List<string>();
    readonly List<SafeFileHandle> processes = new List<SafeFileHandle>();
    public HexProofRunner(int budget) {
        Overall = budget;
        Job = Open(CreateJobObjectW(IntPtr.Zero, IntPtr.Zero));
        var limits = new Limits { Flags = 0x2000 }; // KILL_ON_JOB_CLOSE
        try { Check(SetInformationJobObject(Job, 9, ref limits, Marshal.SizeOf<Limits>())); }
        catch { Job.Dispose(); throw; }
    }
    public long Deadline(int limit) => Clock.ElapsedMilliseconds + limit;
    public int Remaining(long deadline) => (int)Math.Max(0, Math.Min(Overall, deadline) - Clock.ElapsedMilliseconds);
    public uint LimitFlags {
        get {
            Check(QueryInformationJobObject(Job, 9, out Limits limits, Marshal.SizeOf<Limits>(), IntPtr.Zero));
            return limits.Flags;
        }
    }
    public uint Active {
        get {
            Check(QueryInformationJobObject(Job, 1, out Accounting counts, Marshal.SizeOf<Accounting>(), IntPtr.Zero));
            return counts.Active;
        }
    }
    public void Stop() {
        if (Active != 0) {
            Check(TerminateJobObject(Job, 1));
            Trace.Add("terminate");
        }
        var cleanup = Stopwatch.StartNew();
        while (Active != 0) {
            if (cleanup.ElapsedMilliseconds >= 30000) throw new TimeoutException("Proof job did not empty.");
            Thread.Sleep(50);
        }
        Trace.Add("empty");
    }
    public void Dispose() {
        try { Stop(); }
        finally {
            foreach (var process in processes) process.Dispose();
            Job.Dispose();
        }
    }

    public void CloseProcesses() => processes.ForEach(process => process.Dispose());

    public SafeFileHandle Start(string exe, string[] args, string dir, IDictionary environment,
        long deadline, SafeFileHandle assignment) =>
        Start(exe, args, dir, environment, deadline, assignment, null, null);

    unsafe SafeFileHandle Start(string exe, string[] args, string dir, IDictionary environment, long deadline,
        SafeFileHandle assignment, AnonymousPipeServerStream stdout, AnonymousPipeServerStream stderr) {
        if (!Path.IsPathFullyQualified(exe) || !Path.IsPathFullyQualified(dir)) throw new ArgumentException("Absolute paths required.");
        var command = new StringBuilder(string.Join(" ", new[] { exe }.Concat(args).Select(Quote)));
        var entries = environment.Keys.Cast<string>().OrderBy(key => key, StringComparer.OrdinalIgnoreCase)
            .Select(key => key + "=" + environment[key]).ToArray();
        if (entries.Any(entry => entry.Contains('\0'))) throw new ArgumentException("NUL environment entry.");
        var block = string.Join("\0", entries) + "\0\0";
        var security = new Security { Size = Marshal.SizeOf<Security>(), Inherit = 1 };
        using var nul = Open(CreateFileW("NUL", 0xc0000000, 3, ref security, 3, 0, IntPtr.Zero));
        var sink = nul.DangerousGetHandle();
        var handles = stackalloc IntPtr[3] { sink, stdout?.ClientSafePipeHandle.DangerousGetHandle() ?? sink,
            stderr?.ClientSafePipeHandle.DangerousGetHandle() ?? sink };
        var assigned = assignment.DangerousGetHandle();
        UIntPtr size = UIntPtr.Zero;
        InitializeProcThreadAttributeList(IntPtr.Zero, 2, 0, ref size);
        var list = Marshal.AllocHGlobal((IntPtr)size);
        try {
            Check(InitializeProcThreadAttributeList(list, 2, 0, ref size));
            try {
                AddAttribute(list, 0x20002, (IntPtr)handles, stdout == null ? 1u : 3u);
                AddAttribute(list, 0x2000D, (IntPtr)(&assigned), 1);
                var startup = new Startup { Size = Marshal.SizeOf<Startup>(), Flags = 0x100,
                    Input = handles[0], Output = handles[1], Error = handles[2], Attributes = list };
                if (Remaining(deadline) == 0) throw new TimeoutException("Proof deadline elapsed.");
                fixed (char* env = block) {
                    Check(CreateProcessW(exe, command, IntPtr.Zero, IntPtr.Zero, true, 0x08080404,
                        (IntPtr)env, dir, ref startup, out var info));
                    using var thread = new SafeFileHandle(info.Thread, true);
                    var process = new SafeFileHandle(info.Process, true);
                    processes.Add(process);
                    try {
                        stdout?.DisposeLocalCopyOfClientHandle();
                        stderr?.DisposeLocalCopyOfClientHandle();
                        Check(IsProcessInJob(process, Job, out bool member));
                        if (!member) throw new InvalidOperationException("Child is outside the proof job.");
                        if (Remaining(deadline) == 0) throw new TimeoutException("Proof deadline elapsed.");
                        Check(ResumeThread(thread) == 1);
                        return process;
                    } catch {
                        Check(TerminateProcess(process, 1));
                        if (!Wait(process, 30000)) throw new TimeoutException("Suspended child did not exit.");
                        throw;
                    }
                }
            } finally { DeleteProcThreadAttributeList(list); }
        } finally { Marshal.FreeHGlobal(list); }
    }
    static void AddAttribute(IntPtr list, int key, IntPtr value, uint count) =>
        Check(UpdateProcThreadAttribute(list, 0, (IntPtr)key, value, (UIntPtr)(count * IntPtr.Size), IntPtr.Zero, IntPtr.Zero));
    public static bool Wait(SafeFileHandle process, int ms) {
        uint result = WaitForSingleObject(process, (uint)ms);
        Check(result == 0 || result == 258);
        return result == 0;
    }
    public static uint ExitCode(SafeFileHandle process) {
        Check(GetExitCodeProcess(process, out uint code));
        return code;
    }

    public static void CreateWorkspace(string path) => Check(CreateDirectoryW(path, IntPtr.Zero));

    public static string CanonicalDirectory(string path) {
        var security = new Security { Size = Marshal.SizeOf<Security>() };
        // Brief metadata handle, with read/write/delete sharing. No directory lock.
        using var directory = Open(CreateFileW(path, 0x80, 7, ref security, 3, 0x02000000, IntPtr.Zero));
        var full = new StringBuilder(32768);
        uint size = GetFinalPathNameByHandleW(directory, full, full.Capacity, 0);
        Check(size != 0);
        if (size >= full.Capacity || !full.ToString().StartsWith(@"\\?\", StringComparison.Ordinal))
            throw new IOException("Cannot normalize the workspace directory.");
        return full.ToString().Substring(4);
    }

    public uint[] FindEscapes(string root) {
        var ids = new uint[1024];
        int written;
        while (true) {
            Check(K32EnumProcesses(ids, ids.Length * sizeof(uint), out written));
            if (written < ids.Length * sizeof(uint)) break;
            Array.Resize(ref ids, ids.Length * 2);
        }
        var escaped = new List<uint>();
        var prefix = root.TrimEnd('\\') + "\\";
        var image = new StringBuilder(32768);
        foreach (uint pid in ids.Take(written / sizeof(uint))) {
            using var process = OpenProcess(0x101000, false, pid); // SYNCHRONIZE | QUERY_LIMITED_INFORMATION
            if (process.IsInvalid || Wait(process, 0)) continue;
            int size = image.Capacity;
            if (!QueryFullProcessImageNameW(process, 0, image, ref size) ||
                !image.ToString().StartsWith(prefix, StringComparison.OrdinalIgnoreCase)) continue;
            Check(IsProcessInJob(process, Job, out bool member));
            if (!member && !Wait(process, 0)) escaped.Add(pid);
        }
        return escaped.ToArray();
    }

    public sealed record Reply(uint Exit, string Output, string Error = "");

    public Reply Capture(string exe, string[] args, string dir, IDictionary environment, long deadline) =>
        Capture(exe, args, dir, environment, deadline, CancellationToken.None, 1 << 20, 64 << 10, false);

    public Reply Capture(string exe, string[] args, string dir, IDictionary environment, long deadline,
        CancellationToken token, int stdoutCap, int stderrCap, bool retainError) {
        token.ThrowIfCancellationRequested();
        AnonymousPipeServerStream stdout = null, stderr = null;
        using var pending = CancellationTokenSource.CreateLinkedTokenSource(token);
        try {
            stdout = new AnonymousPipeServerStream(PipeDirection.In, HandleInheritability.Inheritable);
            stderr = new AnonymousPipeServerStream(PipeDirection.In, HandleInheritability.Inheritable);
            var process = Start(exe, args, dir, environment, deadline, Job, stdout, stderr);
            var output = Drain(stdout, stdoutCap, true, pending.Token);
            var errors = Drain(stderr, stderrCap, retainError, pending.Token);
            while (true) {
                token.ThrowIfCancellationRequested();
                if (output.IsFaulted) output.GetAwaiter().GetResult();
                if (errors.IsFaulted) errors.GetAwaiter().GetResult();
                int remaining = Remaining(deadline);
                if (remaining == 0) throw new TimeoutException("Proof command timed out.");
                int slice = Math.Min(20, remaining);
                if (Wait(process, slice)) {
                    if (output.IsCompleted && errors.IsCompleted) break;
                    Thread.Sleep(slice);
                }
            }
            var error = errors.GetAwaiter().GetResult();
            var text = output.GetAwaiter().GetResult();
            token.ThrowIfCancellationRequested();
            if (Remaining(deadline) == 0) throw new TimeoutException("Proof command timed out.");
            return new Reply(ExitCode(process), text, error);
        } catch {
            try { Stop(); } catch { /* Keep the original step failure. */ }
            throw;
        } finally {
            pending.Cancel();
            ClosePipe(stderr);
            ClosePipe(stdout);
        }
    }

    // Portable capture serves the offline artifact fixtures. Live verification uses the Windows job.
    public static async Task<Reply> CapturePortable(ProcessStartInfo start, int budget, CancellationToken token,
        int stdoutCap, int stderrCap, bool retainError) {
        token.ThrowIfCancellationRequested();
        if (!start.RedirectStandardOutput || !start.RedirectStandardError)
            throw new ArgumentException("Both worker streams must be redirected.");
        using var pending = CancellationTokenSource.CreateLinkedTokenSource(token);
        pending.CancelAfter(budget);
        using var process = Process.Start(start);
        StreamReader stdout = null, stderr = null;
        try {
            stdout = process.StandardOutput;
            stderr = process.StandardError;
            var output = Drain(stdout.BaseStream, stdoutCap, true, pending.Token);
            var errors = Drain(stderr.BaseStream, stderrCap, retainError, pending.Token);
            var tasks = new HashSet<Task> { output, errors, process.WaitForExitAsync(pending.Token) };
            while (tasks.Count != 0) {
                var done = await Task.WhenAny(tasks).WaitAsync(pending.Token).ConfigureAwait(false);
                tasks.Remove(done);
                await done.ConfigureAwait(false);
            }
            pending.Token.ThrowIfCancellationRequested();
            return new Reply((uint)process.ExitCode, output.Result, errors.Result);
        } catch (OperationCanceledException) when (token.IsCancellationRequested) {
            throw new OperationCanceledException(token);
        } finally {
            try {
                pending.Cancel();
                if (!process.HasExited) {
                    try { process.Kill(true); }
                    catch (InvalidOperationException) when (process.HasExited) { }
                    if (!process.WaitForExit(1000)) throw new TimeoutException("Proof worker did not exit after termination.");
                }
            } finally {
                try { stdout?.Dispose(); } finally { stderr?.Dispose(); }
            }
        }
    }

    static void ClosePipe(AnonymousPipeServerStream pipe) {
        pipe?.DisposeLocalCopyOfClientHandle();
        pipe?.Dispose();
    }

    static async Task<string> Drain(Stream pipe, int cap, bool keep, CancellationToken token) {
        if (cap < 0 || cap == int.MaxValue) throw new ArgumentOutOfRangeException(nameof(cap));
        var buffer = new byte[keep ? cap + 1 : 4096];
        int total = 0, count;
        while ((count = await pipe.ReadAsync(buffer, keep ? total : 0,
            Math.Min(buffer.Length, cap + 1 - total), token).ConfigureAwait(false)) != 0) {
            total += count;
            if (total > cap) throw new IOException("Proof stream limit exceeded.");
        }
        var text = keep ? new UTF8Encoding(false, true).GetString(buffer, 0, total) : "";
        if (text.StartsWith("\ufeff", StringComparison.Ordinal)) throw new IOException("Unexpected UTF-8 BOM.");
        return text;
    }
}
