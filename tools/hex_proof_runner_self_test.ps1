param([string]$DeathChild)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_proof_runner.ps1')
$environment = @{ SystemRoot = $env:SystemRoot; PROOF_VISIBLE = 'a value' }
if ($DeathChild) {
    $runner = [HexProofRunner]::new(30000)
    $null = Start-ProofProcess $runner $DeathChild @('heartbeat') (Get-Location).Path $environment
    Start-Sleep -Seconds 30
    exit 1
}
$root = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid()))).FullName
$image = Join-Path $root 'fake Hex.exe'
function Assert($condition, $label) { if (!$condition) { throw "$label (exit=$script:fixtureExit, active=$($runner.Active), trace=$($runner.Trace -join ','))" } }
function Reject($pattern, [scriptblock]$operation) {
    try { $null = & $operation } catch { if ($_.Exception.Message -match $pattern) { return }; throw }
    Assert $false "expected failure matching $pattern"
}
function Case($name, [scriptblock]$body, $budget = 30000) {
    $dir = Join-Path $root $name
    $null = [IO.Directory]::CreateDirectory($dir)
    $runner = [HexProofRunner]::new($budget)
    try {
        try { $script:fixtureExit = $null; & $body } finally { $runner.Dispose() }
        "ok runner.$name"
    } catch { "FAIL runner.$name"; throw }
}
function Run($arguments, $ms = 5000) {
    $until = $runner.Deadline($ms)
    $child = Start-ProofProcess $runner $image $arguments $dir $environment $until
    ($script:fixtureExit = Wait-ProofProcess $runner $child $until)
}
function Record { Get-Content -LiteralPath (Join-Path $dir 'inspect.json') -Raw | ConvertFrom-Json -AsHashtable }
function Check-Heartbeat($path, [switch]$Growing) {
    $length = [IO.FileInfo]::new($path).Length
    Start-Sleep -Milliseconds 500
    $later = [IO.FileInfo]::new($path).Length
    Assert $(if ($Growing) { $later -gt $length } else { $length -gt 0 -and $later -eq $length }) "heartbeat $length -> $later (expected growth=$Growing)"
}
function Reap-Tree($action, $expected) {
    Assert ((Run @($action) 3000) -eq $expected -and $runner.Active -ge 1) "tree exit $expected and live job member"
    Check-Heartbeat (Join-Path $dir 'heartbeat') -Growing
    $runner.Stop()
    Assert ($runner.Active -eq 0 -and ($runner.Trace -join ',') -ceq 'terminate,empty') 'empty job and termination trace'
    Check-Heartbeat (Join-Path $dir 'heartbeat')
}
try {
    $source = Join-Path $PSScriptRoot 'hex_proof_fake.cs'
    $compile = "Add-Type -Path '$($source.Replace("'", "''"))' -OutputType ConsoleApplication -OutputAssembly '$($image.Replace("'", "''"))' -ReferencedAssemblies System.dll,System.Web.Extensions.dll -ErrorAction Stop"
    & powershell.exe -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($compile)))
    Assert ($LASTEXITCODE -eq 0 -and [IO.File]::Exists($image)) "fixture compiled (compiler exit=$LASTEXITCODE)"
    Case exact_launch {
        foreach ($key in 'HEX_CANARY', 'SIDENOTE_CANARY', 'RUST_LOG', 'GITHUB_CANARY') { [Environment]::SetEnvironmentVariable($key, 'parent') }
        $argv = 'inspect', 'with spaces', 'has"quote', 'trailing slash\', ''
        Assert ((Run $argv) -eq 0) 'inspect child exit'
        $record = Record
        Assert ($record.image -ceq $image -and $record.directory -ceq $dir -and
            ($record.args -join [char]0) -ceq ($argv -join [char]0) -and $record.environment.Count -eq $environment.Count) 'exact image, directory, arguments and environment size'
        foreach ($key in $environment.Keys) { Assert ($record.environment[$key] -ceq $environment[$key]) "environment entry $key" }
    }
    Case in_job_at_start {
        $other = [HexProofRunner]::new(5000)
        try { Reject 'outside the proof job' { $runner.Start($image, @('inspect'), $dir, $environment, $runner.Overall, $other.Job) } }
        finally { $other.Dispose() }
        Assert (![IO.File]::Exists((Join-Path $dir 'inspect.json'))) 'rejected child stayed suspended'
        Assert ((Run @('inspect')) -eq 0) 'assigned child exit'
    }
    Case breakaway_denied {
        Assert ($runner.LimitFlags -eq 0x2000 -and (Run @('breakaway')) -eq 0) "breakaway refused (job flags=$($runner.LimitFlags))"
    }
    Case tree_before_guards_release {
        $path = Join-Path $dir 'guarded'
        [IO.File]::WriteAllText($path, 'fixture')
        $guard = [IO.File]::OpenRead($path)
        try {
            Reap-Tree 'tree' 1
            Reject 'being used by another process' { [IO.File]::Open($path, 'Open', 'Write', 'ReadWrite, Delete').Dispose() }
        } finally { $guard.Dispose() }
        [IO.File]::Open($path, 'Open', 'Write', 'ReadWrite, Delete').Dispose()
    }
    foreach ($action in 'tree', 'nested') {
        Case (@{tree='tree_killed'; nested='nested_job'}[$action]) {
            Reap-Tree $action ([int]($action -eq 'tree'))
        }
    }
    Case kill_on_close {
        $info = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
        $info.WorkingDirectory = $dir
        foreach ($arg in '-NoProfile', '-File', $PSCommandPath, '-DeathChild', $image) { $info.ArgumentList.Add($arg) }
        $outer = [Diagnostics.Process]::Start($info)
        try {
            $beat = Join-Path $dir 'heartbeat'
            while (![IO.File]::Exists($beat) -and !$outer.HasExited -and $runner.Clock.ElapsedMilliseconds -lt 10000) { Start-Sleep -Milliseconds 40 }
            Assert ([IO.File]::Exists($beat) -and !$outer.HasExited) "runner alive with heartbeat (runner exited=$($outer.HasExited))"
            $outer.Kill()
            Assert ($outer.WaitForExit(1500)) 'killed runner exited within 1.5 s'
            Start-Sleep -Milliseconds 500
            Check-Heartbeat $beat
        } finally { if (!$outer.HasExited) { $outer.Kill() }; $outer.Dispose() }
    }
    Case step_limit {
        Reject 'timed out' { Run @('sleep', '60000') 2000 }
        Assert ($runner.Active -eq 0 -and $runner.Clock.ElapsedMilliseconds -lt 4000) "step timed out and reaped (elapsed=$($runner.Clock.ElapsedMilliseconds) ms)"
    }
    Case single_deadline {
        Assert ((Run @('sleep', '4000')) -eq 0) 'first command exited within budget'
        Reject 'timed out' { Run @('sleep', '60000') }
        Assert ($runner.Active -eq 0 -and $runner.Clock.ElapsedMilliseconds -lt 7500) "shared deadline and reaping (elapsed=$($runner.Clock.ElapsedMilliseconds) ms)"
    } 6000
    Case exit_code { Assert ((Run @('exit', '7')) -eq 7) 'child exit code 7' }
    Case resident_nul {
        Assert ((Run @('inspect') 3000) -eq 0) 'NUL inspection child exit'
        $record = Record
        Assert (($record.handles -join ',') -ceq '2,2,2' -and $record.inputEof -eq $true) "NUL handles (types=$($record.handles -join ','), input EOF=$($record.inputEof))"
    }
} finally { [IO.Directory]::Delete($root, $true) }
