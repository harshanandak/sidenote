$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_proof_runner.ps1')
$environment = @{ SystemRoot = $env:SystemRoot }
$root = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid()))).FullName
$source = Join-Path $PSScriptRoot 'hex_proof_fake.cs'
$image = Join-Path $root 'fake Hex.exe'
function Assert($condition, $label) {
    if (!$condition) {
        throw "$label (exit=$script:fixtureExit, active=$($runner.Active), trace=$($runner.Trace -join ','), elapsed=$($runner.Clock.ElapsedMilliseconds) ms)"
    }
}
function Reject($step, [scriptblock]$operation) {
    try { & $operation | ForEach-Object { throw 'Unexpected success output.' } } catch {
        Assert ($_.Exception.Message -ceq "Hex pair qualification failed: $step.") "fixed $step failure (message length=$($_.Exception.Message.Length))"
        return
    }
    Assert $false "missing $step failure"
}
function Case($name, [scriptblock]$body) {
    $dir = [IO.Directory]::CreateDirectory((Join-Path $root $name)).FullName
    $runner = [HexProofRunner]::new(30000)
    try {
        try { $script:fixtureExit = $null; & $body } finally { $runner.Dispose() }
        "ok runner.$name"
    } catch { "FAIL runner.$name"; throw }
}
function Command($argv, $ms = 5000) {
    $result = Invoke-ProofCommand $runner $image $argv $dir $environment $ms 'probe'
    $script:fixtureExit = $result.Exit
    $result
}
$classify = {
    param($reply)
    switch -CaseSensitive ("$($reply.Exit) $($reply.Output.Trim())") {
        '3 {"status":"error","code":"not-running"}' { 'not-running' }
        '0 {"model":{"preparing":{"progress":50}}}' { 'preparing' }
        '0 {"model":{"preparing":null}}' { 'ready' }
        default { throw "Invalid reply at hex-proof-path-canary: $($reply.Output)" }
    }
}
function Ready($mode, $ms) {
    [IO.File]::WriteAllText((Join-Path $dir 'status-mode'), $mode)
    [IO.File]::Delete((Join-Path $dir 'attempts'))
    $result = Wait-ProofReady $runner $image $dir $environment $ms 6000 $classify
    $script:fixtureExit = $result.Exit
    $result
}

Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

public static class HexWorkerFixtureSignal {
    static bool HasExited(string marker) {
        if (!File.Exists(marker)) return false;
        int pid = int.Parse(File.ReadAllText(marker));
        try { using var process = Process.GetProcessById(pid); return process.HasExited; }
        catch (ArgumentException) { return true; }
    }
    public static async Task CancelWhenReady(string child, string parent, CancellationTokenSource signal, CancellationToken finished) {
        var clock = Stopwatch.StartNew();
        while (!File.Exists(child) || (parent != "" && !HasExited(parent))) {
            if (clock.ElapsedMilliseconds > 5000) throw new TimeoutException("Worker fixture did not become ready.");
            await Task.Delay(10).ConfigureAwait(false);
        }
        if (parent != "") await Task.Delay(200).ConfigureAwait(false);
        if (finished.IsCancellationRequested) throw new InvalidOperationException("Worker returned before fixture cancellation.");
        signal.Cancel();
    }
}
'@

function Invoke-FixtureWorker([string[]]$Arguments, [Threading.CancellationToken]$Token = [Threading.CancellationToken]::None, [int]$Limit = 10000) {
    $start = [Diagnostics.ProcessStartInfo]::new($image)
    $start.WorkingDirectory = $dir
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($arg in $Arguments) { $start.ArgumentList.Add($arg) }
    Invoke-HexProofWorker $start $Limit 128 96 $Token -RetainStderr -Trace $workerTrace
}

function Assert-WorkerGone([string]$Marker) {
    $id = [int][IO.File]::ReadAllText((Join-Path $dir $Marker))
    Assert ($id -gt 0 -and !(Get-Process -Id $id -ErrorAction SilentlyContinue)) "worker named by $Marker survived"
}

function Assert-WorkerJobEmpty {
    Assert ($workerTrace -ccontains 'terminate' -and $workerTrace[-1] -ceq 'empty') 'worker job termination and empty observation'
}

function Test-WorkerCancellation([string[]]$Arguments, [switch]$ParentExitsFirst) {
    $workerTrace = [Collections.Generic.List[string]]::new()
    $cancel = [Threading.CancellationTokenSource]::new()
    $finished = [Threading.CancellationTokenSource]::new()
    $parent = if ($ParentExitsFirst) { Join-Path $dir 'worker-parent-pid' } else { '' }
    $signal = [HexWorkerFixtureSignal]::CancelWhenReady((Join-Path $dir 'worker-child-pid'), $parent, $cancel, $finished.Token)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        $refused = $false
        try { $null = Invoke-FixtureWorker $Arguments $cancel.Token }
        catch {
            if ($_.Exception.GetBaseException() -isnot [OperationCanceledException]) { throw }
            $refused = $true
        } finally { $finished.Cancel() }
        Assert ($refused -and $clock.ElapsedMilliseconds -lt 6500) 'caller cancellation must win over the worker deadline'
        Assert-WorkerGone 'worker-child-pid'
        if ($ParentExitsFirst) { Assert-WorkerGone 'worker-parent-pid' }
        Assert-WorkerJobEmpty
    } finally {
        try { $signal.GetAwaiter().GetResult() } finally { $finished.Dispose(); $cancel.Dispose() }
    }
}

try {
    $compile = "Add-Type -Path '$($source.Replace("'", "''"))' -OutputType ConsoleApplication -OutputAssembly '$($image.Replace("'", "''"))' -ReferencedAssemblies System.dll,System.Web.Extensions.dll -ErrorAction Stop"
    & powershell.exe -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($compile)))
    Assert ($LASTEXITCODE -eq 0 -and [IO.File]::Exists($image)) "fixture compile (exit=$LASTEXITCODE)"
    foreach ($stream in 'stdout', 'stderr') {
        Case ($stream + '_cap') {
            $cap = if ($stream -eq 'stdout') { 1MB } else { 64KB }
            $length = if ($stream -eq 'stdout') { $cap } else { 0 }
            $exact = Command @($stream, "$cap")
            Assert ($exact.Exit -eq 0 -and $exact.Output.Length -eq $length) "$stream at cap (expected output=$length, actual=$($exact.Output.Length))"
            if ($stream -eq 'stdout') {
                Assert ($exact.Output.StartsWith('hex-proof-output-canary') -and $exact.Output[-1] -eq [char]0) 'stdout cap preserves first and last bytes'
            }
            $clock = [Diagnostics.Stopwatch]::StartNew()
            Reject 'probe' { Command @($stream, "$($cap + 1)", 'stay-alive') 8000 }
            Assert ([IO.File]::Exists((Join-Path $dir 'at-cap')) -and $runner.Active -eq 0 -and
                $runner.Trace -contains 'terminate' -and $clock.ElapsedMilliseconds -lt 3500) "$stream overflow reaped before deadline (ms=$($clock.ElapsedMilliseconds))"
        }
    }
    Case strict_utf8 {
        foreach ($action in 'bad-utf8', 'bom') {
            Reject 'probe' { Command @($action) }
            Assert ($runner.Active -eq 0) "$action reaped"
        }
    }
    Case pipe_held {
        foreach ($stream in 'stdout', 'stderr') {
            $marker = Join-Path $dir 'pipe-held'
            [IO.File]::Delete($marker)
            $clock = [Diagnostics.Stopwatch]::StartNew()
            Reject 'probe' { Command @('pipe-held', $stream) 2000 }
            Assert ([IO.File]::Exists($marker) -and $runner.Active -eq 0 -and
                $clock.ElapsedMilliseconds -ge 1900 -and $clock.ElapsedMilliseconds -lt 4000) "$stream EOF deadline (ms=$($clock.ElapsedMilliseconds))"
        }
    }
    Case preparing_then_ready {
        $result = Ready 'settle' 4500
        $attempts = [IO.File]::ReadAllText((Join-Path $dir 'attempts'))
        Assert ((& $classify $result) -ceq 'ready' -and $attempts -ceq '3') "ready after not-running and preparing (attempts=$attempts)"
    }
    Case preparing_until_deadline {
        foreach ($mode in 'always', 'late') {
            $clock = [Diagnostics.Stopwatch]::StartNew()
            Reject 'ready' { Ready $mode 2000 }
            $attempts = [int][IO.File]::ReadAllText((Join-Path $dir 'attempts'))
            Assert ($attempts -ge 2 -and $runner.Active -eq 0 -and $clock.ElapsedMilliseconds -ge 1900 -and
                $clock.ElapsedMilliseconds -lt 3200) "$mode readiness deadline (attempts=$attempts, ms=$($clock.ElapsedMilliseconds))"
        }
    }
    Case ready_deadline_diagnostic {
        foreach ($polls in 0, 1) {
            $diagnostic = @{}
            $fixtureRunner = [pscustomobject]@{ Overall = 100; Active = 0; Polls = $polls; Captures = 0 }
            $fixtureRunner | Add-Member ScriptMethod Deadline { 100 }
            $fixtureRunner | Add-Member ScriptMethod Remaining {
                if ($this.Polls -gt 0) { $this.Polls--; return 1 }
                0
            }
            $fixtureRunner | Add-Member ScriptMethod Capture {
                $this.Captures++
                @{ Exit = 0; Output = '{"model":{"preparing":{"progress":50}}}' }
            }
            Reject 'ready' { Wait-ProofReady $fixtureRunner $image $dir $environment 2000 6000 $classify -Diagnostic $diagnostic }
            $expected = if ($polls) { 'preparing' }
            Assert ($diagnostic.predicate -ceq 'expired' -and $diagnostic.state -ceq $expected -and
                $fixtureRunner.Captures -eq $polls) 'expiry before or after a valid status poll'
        }
    }
    Case fixed_step_messages {
        Reject 'ready' { Ready 'malformed' 4500 }
        $attempts = [IO.File]::ReadAllText((Join-Path $dir 'attempts'))
        Assert ($attempts -ceq '1' -and $runner.Active -eq 0) "malformed reply refused immediately (attempts=$attempts)"
        $missing = Join-Path $dir 'hex-proof-path-canary.exe'
        Reject 'input' { Invoke-ProofCommand $runner $missing @('exit', '0') $dir $environment 2000 'hex-proof-path-canary' }
    }
    Case worker_pipe_descendant { Test-WorkerCancellation @('worker-parent', 'pipes') -ParentExitsFirst }
    Case worker_success_descendant {
        $workerTrace = [Collections.Generic.List[string]]::new()
        $replies = @(Invoke-FixtureWorker @('worker-parent', 'closed') | ForEach-Object {
            Assert ($_.Exit -eq 0 -and !$_.Output -and !$_.Error) 'worker succeeded with closed pipes'
            Assert-WorkerGone 'worker-parent-pid'
            Assert-WorkerGone 'worker-child-pid'
            Assert-WorkerJobEmpty
            $_
        })
        Assert ($replies.Count -eq 1) 'one reply after job cleanup'
    }
    Case worker_cleanup_deadline {
        $workerTrace = [Collections.Generic.List[string]]::new()
        $closeFixtureWorker = ${function:Close-HexProofWorker}
        function Close-HexProofWorker($Runner, $Trace) {
            & $closeFixtureWorker $Runner $Trace
            $left = $Runner.Remaining($Runner.Overall)
            if (!$left) { throw 'Fixture expired before injecting cleanup delay.' }
            $Trace.Add('delay')
            Start-Sleep -Milliseconds ($left + 10)
        }
        $replies = [Collections.Generic.List[object]]::new()
        $failure = ''
        try { Invoke-FixtureWorker @('exit', '0') -Limit 2500 | ForEach-Object { $replies.Add($_) } }
        catch { $failure = $_.Exception.Message }
        Assert ($failure -ceq 'Hex worker failed.' -and !$replies.Count -and ($workerTrace -join ',') -ceq 'empty,delay') 'late cleanup is refused'
    }
    Case worker_stream_caps {
        foreach ($stream in 'stdout', 'stderr') {
            $cap = if ($stream -ceq 'stdout') { 128 } else { 96 }
            $workerTrace = [Collections.Generic.List[string]]::new()
            $action = "$stream-utf8"
            $reply = Invoke-FixtureWorker @($action, "$cap")
            $retained = if ($stream -ceq 'stdout') { $reply.Output } else { $reply.Error }
            Assert ([Text.Encoding]::UTF8.GetByteCount($retained) -eq $cap -and $retained.Contains([char]0xe9) -and
                $retained.StartsWith('hex-proof-output-canary')) "$stream retained at exact UTF-8 byte cap"
            $clock = [Diagnostics.Stopwatch]::StartNew()
            $failure = ''
            try { $null = Invoke-FixtureWorker @($action, "$($cap + 1)", 'stay-alive') }
            catch { $failure = $_.Exception.Message }
            Assert ($failure -ceq 'Hex worker failed.' -and $clock.ElapsedMilliseconds -lt 6500 -and
                [IO.File]::Exists((Join-Path $dir 'at-cap'))) "$stream overflow is a fixed refusal before the deadline"
            Assert-WorkerJobEmpty
            [IO.File]::Delete((Join-Path $dir 'at-cap'))
        }
    }
    Case worker_cancellation { Test-WorkerCancellation @('worker-wait') }
} finally { [IO.Directory]::Delete($root, $true) }
