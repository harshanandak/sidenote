using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

public static class HexBoundedWorker {
    public sealed record Reply(string Output, string Error);

    static async Task<string> Read(Stream source, int limit, CancellationToken token) {
        using var output = new MemoryStream();
        var buffer = new byte[8192];
        int remaining = limit;
        while (true) {
            int count = await source.ReadAsync(buffer.AsMemory(0, Math.Min(buffer.Length, remaining + 1)), token)
                .ConfigureAwait(false);
            if (count == 0) break;
            if (count > remaining) throw new InvalidDataException("Hex worker stream exceeds its byte cap.");
            remaining -= count;
            output.Write(buffer, 0, count);
        }
        return Encoding.UTF8.GetString(output.ToArray());
    }

    public static async Task<Reply> Run(ProcessStartInfo start, int outLimit, int errorLimit, CancellationToken token) {
        token.ThrowIfCancellationRequested();
        using var process = Process.Start(start);
        using var stdout = process.StandardOutput;
        using var stderr = process.StandardError;
        using var reads = CancellationTokenSource.CreateLinkedTokenSource(token);
        try {
            var output = Read(stdout.BaseStream, outLimit, reads.Token);
            var errors = Read(stderr.BaseStream, errorLimit, reads.Token);
            var pending = new HashSet<Task> { output, errors, process.WaitForExitAsync(reads.Token) };
            while (pending.Count > 0) {
                var finished = await Task.WhenAny(pending).WaitAsync(token).ConfigureAwait(false);
                pending.Remove(finished);
                await finished.ConfigureAwait(false);
            }
            if (process.ExitCode != 0) throw new InvalidOperationException("Hex worker exited unsuccessfully.");
            token.ThrowIfCancellationRequested();
            return new Reply(output.Result, errors.Result);
        } finally {
            reads.Cancel();
            if (!process.HasExited) {
                try { process.Kill(true); }
                catch (InvalidOperationException) when (process.HasExited) { }
                if (!process.WaitForExit(1000)) throw new TimeoutException("Hex worker did not exit after termination.");
            }
        }
    }
}
