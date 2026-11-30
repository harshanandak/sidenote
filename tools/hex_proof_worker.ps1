if (!('HexProofRunner' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'hex_proof_native.cs') -CompilerOptions '/unsafe'
}

function Invoke-HexProofWorker([Diagnostics.ProcessStartInfo]$Start, [int]$Limit, [int]$StdoutCap, [int]$StderrCap,
    [Threading.CancellationToken]$Token = [Threading.CancellationToken]::None, [switch]$RetainStderr,
    [Collections.Generic.List[string]]$Trace) {
    try {
        if ($IsWindows) {
            $environment = @{}
            foreach ($entry in $Start.Environment.GetEnumerator()) { $environment[$entry.Key] = $entry.Value }
            $directory = if ($Start.WorkingDirectory) { $Start.WorkingDirectory } else { [Environment]::CurrentDirectory }
            $runner = [HexProofRunner]::new($Limit)
            try {
                $reply = $runner.Capture($Start.FileName, [string[]]$Start.ArgumentList, $directory, $environment,
                    $runner.Overall, $Token, $StdoutCap, $StderrCap, $RetainStderr.IsPresent)
            } finally {
                try { $runner.Dispose() }
                finally { if ($null -ne $Trace) { $Trace.AddRange($runner.Trace) } }
            }
        } else {
            $capture = [HexProofRunner]::CapturePortable($Start, $Limit, $Token, $StdoutCap, $StderrCap, $RetainStderr.IsPresent)
            $reply = $capture.GetAwaiter().GetResult()
        }
        if ($reply.Exit -ne 0) { throw 'Worker exited unsuccessfully.' }
        $Token.ThrowIfCancellationRequested()
        $reply
    } catch {
        $cause = $_.Exception.GetBaseException()
        if ($cause -is [OperationCanceledException] -and $Token.IsCancellationRequested) { throw $cause }
        throw 'Hex worker failed.'
    }
}
