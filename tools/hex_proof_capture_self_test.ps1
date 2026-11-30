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
    Case fixed_step_messages {
        Reject 'ready' { Ready 'malformed' 4500 }
        $attempts = [IO.File]::ReadAllText((Join-Path $dir 'attempts'))
        Assert ($attempts -ceq '1' -and $runner.Active -eq 0) "malformed reply refused immediately (attempts=$attempts)"
        $missing = Join-Path $dir 'hex-proof-path-canary.exe'
        Reject 'input' { Invoke-ProofCommand $runner $missing @('exit', '0') $dir $environment 2000 'hex-proof-path-canary' }
    }
} finally { [IO.Directory]::Delete($root, $true) }
