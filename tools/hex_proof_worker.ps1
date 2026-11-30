if (!('HexProofRunner' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'hex_proof_native.cs') -CompilerOptions '/unsafe'
}

function Close-HexProofWorker($Runner, [Collections.Generic.List[string]]$Trace) {
    # Dispose attempts to empty the job and closes it even if the empty check fails.
    try { $Runner.Dispose() }
    finally { if ($null -ne $Trace) { $Trace.AddRange($Runner.Trace) } }
}

function Invoke-HexProofWorker([Diagnostics.ProcessStartInfo]$Start, [int]$Limit, [int]$StdoutCap, [int]$StderrCap,
    [Threading.CancellationToken]$Token = [Threading.CancellationToken]::None, [switch]$RetainStderr, [switch]$PortableFixture,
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
            } finally { Close-HexProofWorker $runner $Trace }
            if (!$runner.Remaining($runner.Overall)) { throw 'Worker deadline elapsed during cleanup.' }
        } elseif ($PortableFixture) {
            $capture = [HexProofRunner]::CapturePortable($Start, $Limit, $Token, $StdoutCap, $StderrCap, $RetainStderr.IsPresent)
            $reply = $capture.GetAwaiter().GetResult()
        } else { throw 'Live workers require a Windows job.' }
        if ($reply.Exit -ne 0) { throw 'Worker exited unsuccessfully.' }
        $Token.ThrowIfCancellationRequested()
        $reply
    } catch {
        $cause = $_.Exception.GetBaseException()
        if ($cause -is [OperationCanceledException] -and $Token.IsCancellationRequested) { throw $cause }
        throw 'Hex worker failed.'
    }
}
