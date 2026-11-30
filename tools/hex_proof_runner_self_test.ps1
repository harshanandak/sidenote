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
$root = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
$image = Join-Path $root 'fake Hex.exe'
$null = [IO.Directory]::CreateDirectory($root)
function Assert($condition) { if (!$condition) { throw 'Fixture assertion failed.' } }
function Reject($pattern, [scriptblock]$operation) {
    try { $null = & $operation } catch { if ($_.Exception.Message -match $pattern) { return }; throw }
    throw 'Expected failure.'
}
function Case($name, [scriptblock]$body, $budget = 30000) {
    $dir = Join-Path $root $name
    $null = [IO.Directory]::CreateDirectory($dir)
    $runner = [HexProofRunner]::new($budget)
    try {
        try { & $body } finally { $runner.Dispose() }
        "ok runner.$name"
    } catch { "FAIL runner.$name"; throw }
}
function Run($arguments, $ms = 5000) {
    $until = $runner.Deadline($ms)
    $child = Start-ProofProcess $runner $image $arguments $dir $environment $until
    Wait-ProofProcess $runner $child $until
}
function Record { Get-Content -LiteralPath (Join-Path $dir 'inspect.json') -Raw | ConvertFrom-Json -AsHashtable }
function HeartbeatStable($path) {
    $length = [IO.FileInfo]::new($path).Length
    Start-Sleep -Milliseconds 500
    Assert ($length -gt 0 -and [IO.FileInfo]::new($path).Length -eq $length)
}
try {
    $source = Join-Path $PSScriptRoot 'hex_proof_fake.cs'
    $compile = "Add-Type -Path '$($source.Replace("'", "''"))' -OutputType ConsoleApplication -OutputAssembly '$($image.Replace("'", "''"))' -ReferencedAssemblies System.dll,System.Web.Extensions.dll -ErrorAction Stop"
    & powershell.exe -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($compile)))
    Assert ($LASTEXITCODE -eq 0 -and [IO.File]::Exists($image))
    Case exact_launch {
        foreach ($key in 'HEX_CANARY', 'SIDENOTE_CANARY', 'RUST_LOG', 'GITHUB_CANARY') { [Environment]::SetEnvironmentVariable($key, 'parent') }
        $argv = 'inspect', 'with spaces', 'has"quote', 'trailing slash\', ''
        Assert ((Run $argv) -eq 0)
        $record = Record
        Assert ($record.image -ceq $image -and $record.directory -ceq $dir -and
            ($record.args -join [char]0) -ceq ($argv -join [char]0) -and $record.environment.Count -eq $environment.Count)
        foreach ($key in $environment.Keys) { Assert ($record.environment[$key] -ceq $environment[$key]) }
    }
    Case in_job_at_start {
        $other = [HexProofRunner]::new(5000)
        try { Reject 'outside the proof job' { $runner.Start($image, @('inspect'), $dir, $environment, $runner.Overall, $other.Job) } }
        finally { $other.Dispose() }
        Assert (![IO.File]::Exists((Join-Path $dir 'inspect.json')))
        Assert ((Run @('inspect')) -eq 0)
    }
    Case breakaway_denied {
        Assert ($runner.LimitFlags -eq 0x2000 -and (Run @('breakaway')) -eq 0)
    }
    Case tree_before_guards_release {
        $path = Join-Path $dir 'guarded'
        [IO.File]::WriteAllText($path, 'fixture')
        $guard = [IO.File]::OpenRead($path)
        try {
            Assert ((Run @('tree')) -eq 1 -and $runner.Active -eq 1)
            $runner.Stop()
            Assert ($runner.Active -eq 0 -and ($runner.Trace -join ',') -ceq 'terminate,empty')
            Reject 'being used by another process' { [IO.File]::Open($path, 'Open', 'Write', 'ReadWrite, Delete').Dispose() }
        } finally { $guard.Dispose() }
        [IO.File]::Open($path, 'Open', 'Write', 'ReadWrite, Delete').Dispose()
        HeartbeatStable (Join-Path $dir 'heartbeat')
    }
    foreach ($action in 'tree', 'nested') {
        Case (@{tree='tree_killed'; nested='nested_job'}[$action]) {
            Assert ((Run @($action) 3000) -eq [int]($action -eq 'tree') -and $runner.Active -eq 1)
            $runner.Stop()
            Assert ($runner.Active -eq 0 -and ($runner.Trace -join ',') -ceq 'terminate,empty')
            HeartbeatStable (Join-Path $dir 'heartbeat')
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
            Assert ([IO.File]::Exists($beat) -and !$outer.HasExited)
            $outer.Kill()
            Assert ($outer.WaitForExit(1500))
            Start-Sleep -Milliseconds 500
            HeartbeatStable $beat
        } finally { if (!$outer.HasExited) { $outer.Kill() }; $outer.Dispose() }
    }
    Case step_limit {
        Reject 'timed out' { Run @('sleep', '60000') 2000 }
        Assert ($runner.Active -eq 0 -and $runner.Clock.ElapsedMilliseconds -lt 4000)
    }
    Case single_deadline {
        Assert ((Run @('sleep', '4000')) -eq 0)
        Reject 'timed out' { Run @('sleep', '60000') }
        Assert ($runner.Active -eq 0 -and $runner.Clock.ElapsedMilliseconds -lt 7500)
    } 6000
    Case exit_code { Assert ((Run @('exit', '7')) -eq 7) }
    Case resident_nul {
        Assert ((Run @('inspect') 3000) -eq 0)
        $record = Record
        Assert (($record.handles -join ',') -ceq '2,2,2' -and $record.inputEof -eq $true)
    }
} finally { [IO.Directory]::Delete($root, $true) }
