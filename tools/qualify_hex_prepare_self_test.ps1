#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
$suite = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid().ToString('N')))).FullName
$checkout = Join-Path $suite 'checkout'
$root = Join-Path $suite 'runner'
$tools = Join-Path $checkout 'tools'
$traceFile = Join-Path $suite 'calls.txt'
$python = Join-Path $suite 'python.exe'
$entry = Join-Path $tools 'qualify_hex_prepare.ps1'
try {
    $null = [IO.Directory]::CreateDirectory($tools)
    $null = [IO.Directory]::CreateDirectory($root)
    [IO.File]::WriteAllText($python, 'fixture')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'qualify_hex_prepare.ps1') -Destination $entry
    $null = & git -C $checkout init -q
    if ($LASTEXITCODE -ne 0) { throw 'FAIL prepare.entry.fixture_checkout' }
    $null = & git -C $checkout -c user.name=Fixture -c user.email=fixture@example.invalid commit -q --allow-empty -m fixture
    if ($LASTEXITCODE -ne 0) { throw 'FAIL prepare.entry.fixture_commit' }
    $sha = & git -C $checkout rev-parse HEAD
    if ($LASTEXITCODE -ne 0) { throw 'FAIL prepare.entry.fixture_sha' }

    [IO.File]::WriteAllText((Join-Path $tools 'qualify_hex_prepare_internal.ps1'), @'
function Add-FixtureStep([string]$Name) {
    [IO.File]::AppendAllText($env:HEX_ENTRY_FIXTURE_TRACE, "$Name ")
}
Add-FixtureStep 'load'
if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'loader_boundary') { throw 'hex-proof-path-canary' }
function Resolve-ProofWorkRoot([string]$Root) {
    if ($Root -cne $env:RUNNER_TEMP) { throw 'wrong stage root' }
    $Root
}
function Save-HexQualificationPublicArchive {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$StageRoot)
    Add-FixtureStep 'archive'
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'archive_refusal') { throw 'hex-proof-path-canary' }
    [IO.File]::WriteAllText((Join-Path $StageRoot 'fleurs-en-us-test.tar.gz'), 'archive')
}
function Save-HexQualificationInstaller([string]$StageRoot) {
    Add-FixtureStep 'installer'
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'installer_refusal') { throw 'hex-proof-path-canary' }
    [IO.File]::WriteAllText((Join-Path $StageRoot 'HexSetup.exe'), 'installer')
}
function Get-HexQualificationPins { @{ target = 'windows_x86_64'; public_speech = @{ sha256 = 'pinned' } } }
function Invoke-HexInstallerPreparation([string]$WorkRoot, [string]$InputDirectory, [string]$ContractJson, [string]$SourceCommit) {
    Add-FixtureStep 'observe'
    $contract = $ContractJson | ConvertFrom-Json -AsHashtable
    if ($SourceCommit -cne $env:GITHUB_SHA -or $contract.sidenote.source_commit -cne $SourceCommit -or
        $contract.mode -cne 'prepare' -or $contract.public_speech.sha256 -cne 'pinned' -or
        ![IO.Directory]::Exists($WorkRoot) -or $WorkRoot -ceq $InputDirectory -or
        [IO.File]::ReadAllText((Join-Path $InputDirectory 'evidence.json')) -cne '{"artifact":"verified"}' -or
        [IO.File]::ReadAllText((Join-Path $InputDirectory 'HexSetup.exe')) -cne 'installer' -or
        [IO.File]::ReadAllText((Join-Path $InputDirectory 'public-audio.wav')) -cne 'speech') { throw 'wrong contract or file' }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'sanitized_observation') { throw 'Hex pair qualification failed: verify-install.' }
    @{ mode = 'prepare'; status = 'prepared'; sidenote_source_commit = $SourceCommit }
}
'@)
    [IO.File]::WriteAllText((Join-Path $tools 'hex_prepare_entry_tools.ps1'), @'
if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'tool_loader_boundary') { throw 'hex-proof-path-canary' }
function Invoke-HexPreparationTool([string]$Image, [string[]]$Arguments, [string]$Directory, [int]$Limit) {
    if ($Limit -le 0 -or ![IO.Directory]::Exists($Directory)) { throw 'unbounded tool' }
    $venv = Join-Path $Directory 'venv'
    $venvPython = Join-Path $venv 'Scripts\python.exe'
    if ($Arguments[2] -ceq 'venv') {
        Add-FixtureStep 'venv'
        if ($Image -cne $env:HEX_ENTRY_FIXTURE_PYTHON -or
            ($Arguments -join '|') -cne "-I|-m|venv|$venv") { throw 'wrong venv invocation' }
    } elseif ($Arguments[2] -ceq 'pip') {
        Add-FixtureStep 'pip'
        if ($Image -cne $venvPython -or $Arguments[0] -cne '-I' -or
            $Arguments -cnotcontains '--require-hashes' -or $Arguments -cnotcontains '--only-binary' -or
            $Arguments[-1] -cne (Join-Path $PSScriptRoot 'hex_prepare_speech_requirements.txt')) { throw 'wrong lock invocation' }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'lock_refusal') { throw 'hex-proof-output-canary' }
    } elseif ($Arguments[0] -ceq '-I') {
        Add-FixtureStep 'speech'
        if ($Image -cne $venvPython -or $Arguments.Count -ne 3 -or
            $Arguments[1] -cne (Join-Path $PSScriptRoot 'hex_prepare_speech.py') -or
            [IO.File]::ReadAllText((Join-Path $Arguments[2] 'fleurs-en-us-test.tar.gz')) -cne 'archive') { throw 'wrong speech invocation' }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'speech_refusal') { throw 'hex-proof-output-canary' }
        [IO.File]::WriteAllText((Join-Path $Arguments[2] 'public-audio.wav'), 'speech')
    } else {
        Add-FixtureStep 'artifacts'
        if ($Image -cne (Join-Path $PSHOME 'pwsh.exe') -or
            $Arguments[3] -cne (Join-Path $PSScriptRoot 'qualify_hex_artifacts.ps1') -or
            ($Arguments[4..7] -join '|') -cne "-Candidate|dev-1782|-StageRoot|$(Join-Path $Directory 'inputs')") {
            throw 'wrong artifact invocation'
        }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'artifact_refusal') { throw 'hex-proof-output-canary' }
        '{"artifact":"verified"}'
    }
}
'@)

    $allSteps = 'load archive venv pip speech artifacts installer observe'
    $cases = [ordered]@{
        protected_main = @('', $allSteps)
        release_excluded = @('input', '')
        pull_request_excluded = @('input', '')
        unprotected_main = @('input', '')
        other_ref = @('input', '')
        wrong_sha = @('input', '')
        loader_boundary = @('load', 'load')
        tool_loader_boundary = @('load', 'load')
        archive_refusal = @('archive', 'load archive')
        lock_refusal = @('python', 'load archive venv pip')
        speech_refusal = @('speech', 'load archive venv pip speech')
        artifact_refusal = @('artifacts', 'load archive venv pip speech artifacts')
        installer_refusal = @('installer', 'load archive venv pip speech artifacts installer')
        sanitized_observation = @('verify-install', $allSteps)
    }
    foreach ($case in $cases.Keys) {
        [IO.File]::WriteAllText($traceFile, '')
        $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
        $start.UseShellExecute = $false
        $start.RedirectStandardOutput = $true
        $start.RedirectStandardError = $true
        foreach ($arg in '-NoProfile', '-NonInteractive', '-OutputFormat', 'Text', '-File', $entry, '-PythonExe', $python) {
            $start.ArgumentList.Add($arg)
        }
        $start.Environment['RUNNER_TEMP'] = $root
        $start.Environment['GITHUB_ACTIONS'] = 'true'
        $start.Environment['RUNNER_ENVIRONMENT'] = 'github-hosted'
        $start.Environment['GITHUB_EVENT_NAME'] = switch -CaseSensitive ($case) {
            'release_excluded' { 'push' }
            'pull_request_excluded' { 'pull_request' }
            default { 'workflow_dispatch' }
        }
        $start.Environment['GITHUB_REF'] = if ($case -ceq 'other_ref') { 'refs/heads/topic' } else { 'refs/heads/main' }
        $start.Environment['GITHUB_REF_PROTECTED'] = if ($case -ceq 'unprotected_main') { 'false' } else { 'true' }
        $start.Environment['GITHUB_SHA'] = if ($case -ceq 'wrong_sha') { 'f' * 40 } else { $sha }
        $start.Environment['HEX_ENTRY_FIXTURE_TRACE'] = $traceFile
        $start.Environment['HEX_ENTRY_FIXTURE_PYTHON'] = $python
        $start.Environment['HEX_ENTRY_FIXTURE_CASE'] = $case
        $child = [Diagnostics.Process]::Start($start)
        try {
            $stdout = $child.StandardOutput.ReadToEndAsync()
            $stderr = $child.StandardError.ReadToEndAsync()
            if (!$child.WaitForExit(20000)) { $child.Kill($true); throw "FAIL prepare.entry.$case timeout" }
            $out = $stdout.GetAwaiter().GetResult().Trim()
            $err = $stderr.GetAwaiter().GetResult().Trim()
            $expected, $steps = $cases[$case]
            if ([IO.File]::ReadAllText($traceFile).Trim() -cne $steps -or [IO.Directory]::GetFileSystemEntries($root).Length) {
                throw "FAIL prepare.entry.$case ordering or cleanup"
            }
            if ($expected) {
                if ($child.ExitCode -ne 1 -or $out -or $err -cne "Hex installer preparation failed: $expected.") {
                    throw "FAIL prepare.entry.$case fixed failure"
                }
            } else {
                if ($child.ExitCode -ne 0 -or $err) { throw "FAIL prepare.entry.$case result" }
                $record = $out | ConvertFrom-Json -AsHashtable
                if ($record.Count -ne 3 -or $record.mode -cne 'prepare' -or $record.status -cne 'prepared' -or
                    $record.sidenote_source_commit -cne $sha) { throw "FAIL prepare.entry.$case projection" }
            }
            "ok prepare.entry.$case"
        } finally { $child.Dispose() }
    }

    . (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1')
    . (Join-Path $PSScriptRoot 'hex_prepare_entry_tools.ps1')
    $command = 'if ($env:GITHUB_ACTIONS) { exit 1 }; [Console]::Write("captured")'
    $reply = Invoke-HexPreparationTool (Join-Path $PSHOME 'pwsh.exe') @('-NoProfile', '-NonInteractive', '-Command', $command) $root 15000
    if ($reply -cne 'captured') { throw 'FAIL prepare.entry.bounded_child' }
    'ok prepare.entry.bounded_child'
} finally { [IO.Directory]::Delete($suite, $true) }
'ok qualification.prepare.trusted_acquisition'
'ok qualification.prepare.sanitized_evidence'
'ok qualification.prepare.loader_boundary'
'ok qualification.prepare.entry'
