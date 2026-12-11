#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_qualification_fixture_helpers.ps1')
. (Join-Path $PSScriptRoot 'hex_proof_json.ps1')
. (Join-Path $PSScriptRoot 'hex_proof_status_field.ps1')
. (Join-Path $PSScriptRoot 'hex_proof_workspace.ps1')

function Read-SeededPreparationOutput([string]$Text) {
    if ($Text -cnotmatch '(?s)\A\{.*\}\r?\n\z') { throw 'Invalid seeded preparation output framing.' }
    Read-ProofJson $Text
}

function Clear-FixtureShellReadOnly([string]$ProfilePath) {
    $menu = Join-Path $ProfilePath 'AppData\Roaming\Microsoft\Windows\Start Menu'
    foreach ($folder in (Join-Path $menu 'Programs'), $menu) {
        if (![IO.Directory]::Exists($folder)) { continue }
        Assert-ProofChain $folder
        $flags = [IO.File]::GetAttributes($folder)
        if ($flags -band [IO.FileAttributes]::ReadOnly) {
            [IO.File]::SetAttributes($folder, ($flags -band (-bnot [IO.FileAttributes]::ReadOnly)))
        }
    }
}

function Read-FixtureShellWorkspace {
    try { $path = [IO.File]::ReadAllText($shellPathNote) }
    catch { throw 'FAIL prepare.shell_fixture_workspace' }
    $pattern = '\A' + [regex]::Escape($root) + '\\hex-prepare-[0-9a-f]{32}\\proof\\[0-9a-f]{32}\z'
    if ($path -notmatch $pattern) { throw 'Invalid shell fixture workspace.' }
    $path
}

function Remove-FixtureShellStage([string]$WorkspacePath) {
    try {
        Clear-FixtureShellReadOnly (Join-Path $WorkspacePath 'profile')
        $stage = [IO.Path]::GetDirectoryName([IO.Path]::GetDirectoryName($WorkspacePath))
        if ([IO.Directory]::Exists($stage)) {
            Assert-ProofChain $stage
            [IO.Directory]::Delete($stage, $true)
        }
    } catch { throw 'FAIL prepare.shell_entry_teardown' }
}

if (!$env:pythonLocation -or ![IO.Path]::IsPathFullyQualified($env:pythonLocation)) {
    throw 'FAIL prepare.entry.fixture_python_location'
}
$realPython = Join-Path $env:pythonLocation 'python.exe'
if (![IO.File]::Exists($realPython)) { throw 'FAIL prepare.entry.fixture_python_missing' }
$suite = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid().ToString('N')))).FullName
$checkout = Join-Path $suite 'checkout'
$root = Join-Path $suite 'runner'
$tools = Join-Path $checkout 'tools'
$traceFile = Join-Path $suite 'calls.txt'
$shellPathNote = Join-Path $suite 'shell-path.txt'
$pidFile = Join-Path $suite 'speech-pid.txt'
$python = Join-Path $suite 'python.exe'
$entry = Join-Path $tools 'qualify_hex_prepare.ps1'
try {
    $null = [IO.Directory]::CreateDirectory($tools)
    $null = [IO.Directory]::CreateDirectory($root)
    [IO.File]::WriteAllText($python, 'fixture')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'qualify_hex_prepare.ps1') -Destination $entry
    foreach ($name in 'hex_proof_worker.ps1', 'hex_proof_native.cs', 'hex_proof_status_field.ps1') {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $tools
    }
    New-HexProofFixtureBinary (Join-Path $suite 'fake.exe')
    [IO.File]::Copy((Join-Path $suite 'fake.exe'), (Join-Path $suite 'git.exe'))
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
function Get-FixtureShellProfile([string]$WorkRoot, [string]$Leaf) {
    if ($Leaf -cnotmatch '\A[0-9a-f]{32}\z') { throw 'Invalid fixture workspace leaf.' }
    $workspacePath = Join-Path $WorkRoot $Leaf
    [IO.File]::WriteAllText($env:HEX_ENTRY_FIXTURE_SHELL_PATH, $workspacePath)
    Join-Path $workspacePath 'profile'
}
function Add-FixtureReadOnlyShellDirectories([string]$ProfilePath) {
    $menu = Join-Path $ProfilePath 'AppData\Roaming\Microsoft\Windows\Start Menu'
    $programs = [IO.Directory]::CreateDirectory((Join-Path $menu 'Programs')).FullName
    foreach ($folder in $menu, $programs) {
        [IO.File]::SetAttributes($folder, ([IO.File]::GetAttributes($folder) -bor [IO.FileAttributes]::ReadOnly))
    }
}
Add-FixtureStep 'load'
if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'loader_boundary') { throw 'hex-proof-path-canary' }
. (Join-Path $env:HEX_ENTRY_FIXTURE_TOOLS 'hex_proof_workspace.ps1')
if ($env:HEX_ENTRY_FIXTURE_CASE -cin 'cleanup_blocked', 'cleanup_readonly', 'cleanup_missing_root', 'cleanup_residue_throws',
    'cleanup_residue_unlisted', 'cleanup_residue_prior', 'cleanup_residue_unknown_part', 'cleanup_residue_multiple') {
    function Get-ProofRootCleanupResidual([string]$Root) {
        Add-FixtureStep 'inspect'
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'cleanup_residue_unlisted') {
            Write-Warning 'hex-proof-output-canary'
            return "proof.readonly_dir.$Root"
        }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'cleanup_residue_unknown_part') { return 'surprise.readonly_dir' }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'cleanup_residue_multiple') { return 'proof.readonly_dir', 'root.readonly_dir' }
        throw "hex-proof-output-canary $Root"
    }
}
if ($env:HEX_ENTRY_FIXTURE_CASE -clike 'composed_*') {
    . (Join-Path $env:HEX_ENTRY_FIXTURE_TOOLS 'hex_prepare_composed_fixture.ps1')
    return
}
. (Join-Path $env:HEX_ENTRY_FIXTURE_TOOLS 'hex_qualification_inputs.ps1')
$verifyFixtureFile = ${function:Assert-HexQualificationFile}
function Assert-HexQualificationFile([string]$Directory, [string]$Name, $Identity) {
    Add-FixtureStep 'wav'
    & $verifyFixtureFile $Directory $Name $Identity
}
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
function Save-HexQualificationModel([string]$StageRoot) {
    Add-FixtureStep 'model'
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'model_failure_canaries') {
        throw 'Hex model acquisition failed: digest. https://example.invalid/?sig=hex-proof-output-canary C:\hex-proof-path-canary\seed'
    }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'model_wrong_error_family') {
        throw 'Hex archive acquisition failed: digest.'
    }
    $model = Get-HexQualificationModelPin
    [IO.File]::WriteAllText((Join-Path $StageRoot $model.filename), 'pinned model')
}
function Get-HexQualificationPins {
    $body = if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'wav_size') { 'short' } else { 'speech' }
    $digest = [Security.Cryptography.SHA256]::HashData([Text.Encoding]::ASCII.GetBytes($body))
    @{
        target = 'windows_x86_64'; hex_model = Get-HexQualificationModelPin
        public_speech = @{ bytes = 6; sha256 = [Convert]::ToHexString($digest).ToLowerInvariant() }
    }
}
function Invoke-HexInstallerPreparation([string]$WorkRoot, [string]$InputDirectory, [string]$ContractJson, [string]$SourceCommit,
    [string]$ModelSeedPath, [string]$Leaf, [hashtable]$WorkspaceAcquisition) {
    Add-FixtureStep 'observe'
    $contract = $ContractJson | ConvertFrom-Json -AsHashtable
    if ($SourceCommit -cne $env:GITHUB_SHA -or $contract.sidenote.source_commit -cne $SourceCommit -or
        $contract.mode -cne 'prepare' -or $contract.public_speech.sha256 -cne (Get-HexQualificationPins).public_speech.sha256 -or
        $ModelSeedPath -cne (Join-Path $InputDirectory $contract.hex_model.filename) -or [IO.File]::ReadAllText($ModelSeedPath) -cne 'pinned model' -or
        ![IO.Directory]::Exists($WorkRoot) -or $WorkRoot -ceq $InputDirectory -or
        [IO.File]::ReadAllText((Join-Path $InputDirectory 'evidence.json')) -cne '{"artifact":"verified"}' -or
        [IO.File]::ReadAllText((Join-Path $InputDirectory 'HexSetup.exe')) -cne 'installer' -or
        [IO.File]::ReadAllText((Join-Path $InputDirectory 'public-audio.wav')) -cne 'speech') { throw 'wrong contract or file' }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'sanitized_observation') { throw 'Hex pair qualification failed: verify-install.' }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'ready_unlisted_state') {
        throw 'Hex pair qualification failed: ready.expired (last=hex-proof-output-canary).'
    }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'ready_unlisted_capture_state') {
        throw 'Hex pair qualification failed: ready.expired (last=capture-recording).'
    }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'ready_trailing_text') {
        throw 'Hex pair qualification failed: ready.status_command (7; code=unknown). hex-proof-path-canary'
    }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'ready_unlisted_code') {
        throw 'Hex pair qualification failed: ready.status_command (1; code=not-running).'
    }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'ready_unlisted_field') {
        throw 'Hex pair qualification failed: ready.reply (field=modelXinstalled; last=preparing).'
    }
    switch -CaseSensitive ($env:HEX_ENTRY_FIXTURE_CASE) {
        'ready_exit_overflow' { throw 'Hex pair qualification failed: ready.status_command (4294967296; code=unknown).' }
        'ready_exit_three' { throw 'Hex pair qualification failed: ready.status_command (3; code=transport).' }
        'ready_exit_legacy' { throw 'Hex pair qualification failed: ready.status_command (7).' }
        'ready_exit_max' { throw 'Hex pair qualification failed: ready.status_command (4294967295; code=unknown).' }
        'ready_unlisted_listener_field' { throw 'Hex pair qualification failed: ready.reply (field=listenerXrunning; last=unknown).' }
        'ready_listener_trailing_text' { throw 'Hex pair qualification failed: ready.reply (field=listener.running; last=unknown). hex-proof-output-canary' }
    }
    $mode = if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'wrong_mode') { 'full' } else { 'prepare' }
    $status = if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'wrong_status') { 'qualified' } else { 'prepared' }
    if ($env:HEX_ENTRY_FIXTURE_CLEANUP) {
        # Wait for the parent to block deletion before returning or throwing.
        $readyEvent = [Threading.EventWaitHandle]::OpenExisting("${env:HEX_ENTRY_FIXTURE_CLEANUP}-ready")
        try {
            $lockedEvent = [Threading.EventWaitHandle]::OpenExisting("${env:HEX_ENTRY_FIXTURE_CLEANUP}-locked")
            try {
                $null = $readyEvent.Set()
                if (!$lockedEvent.WaitOne(10000)) { throw 'Fixture did not lock the staged file.' }
            } finally { $lockedEvent.Dispose() }
        } finally { $readyEvent.Dispose() }
    }
    if ($env:HEX_ENTRY_FIXTURE_CASE -cin 'cleanup_shell_attrs', 'cleanup_shell_prior') {
        $profilePath = Get-FixtureShellProfile $WorkRoot $Leaf
        $workspacePath = [IO.Path]::GetDirectoryName($profilePath)
        [HexProofRunner]::CreateWorkspace($workspacePath)
        $WorkspaceAcquisition.Root = $workspacePath
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'cleanup_shell_prior') { Add-FixtureReadOnlyShellDirectories $profilePath }
        else { [IO.File]::WriteAllText($profilePath, 'not a directory') }
    }
    if ($env:HEX_ENTRY_FIXTURE_CLEANUP_MESSAGE) { throw $env:HEX_ENTRY_FIXTURE_CLEANUP_MESSAGE }
    if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'cleanup_missing_root') {
        $fixtureOwned = [IO.DirectoryInfo]::new([IO.Path]::GetDirectoryName($InputDirectory))
        if ($fixtureOwned.Parent.FullName -ine $env:RUNNER_TEMP -or $fixtureOwned.Name -cnotmatch '\Ahex-prepare-[0-9a-f]{32}\z' -or
            ($fixtureOwned.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected fixture root.' }
        [IO.Directory]::Delete($fixtureOwned.FullName, $true)
        Add-FixtureStep 'removed_owned_root'
    }
    $verified = switch -CaseSensitive ($env:HEX_ENTRY_FIXTURE_CASE) {
        'unverified_seed' { $false }
        'untyped_seed' { 'false' }
        default { $true }
    }
    $fixtureResult = @{ mode = $mode; status = $status; sidenote_source_commit = $SourceCommit
        seed_verified = $verified; capture_exercised = $false }
    switch -CaseSensitive ($env:HEX_ENTRY_FIXTURE_CASE) {
        'capture_marker_missing' { $null = $fixtureResult.Remove('capture_exercised') }
        'capture_marker_true' { $fixtureResult.capture_exercised = $true }
        'capture_marker_string' { $fixtureResult.capture_exercised = 'false' }
        'capture_marker_empty' { $fixtureResult.capture_exercised = '' }
        'capture_marker_null' { $fixtureResult.capture_exercised = $null }
    }
    $fixtureResult
}
'@)
    [IO.File]::WriteAllText((Join-Path $tools 'hex_prepare_entry_tools.ps1'), @'
if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'tool_loader_boundary') { throw 'hex-proof-path-canary' }
if ($env:HEX_ENTRY_FIXTURE_CASE -clike 'composed_*') { return }
if ($env:HEX_ENTRY_FIXTURE_CASE -cin 'speech_startup', 'speech_timeout') {
    $resolveFixtureWorkRoot = (Get-Item -LiteralPath Function:Resolve-ProofWorkRoot).ScriptBlock
    . (Join-Path $env:HEX_ENTRY_FIXTURE_TOOLS 'qualify_hex_pair_internal.ps1')
    . (Join-Path $env:HEX_ENTRY_FIXTURE_TOOLS 'hex_prepare_entry_tools.ps1')
    $runFixtureChild = ${function:Invoke-HexPreparationTool}
    # Loading the production helper also loads its workspace resolver; staging must keep the fixture resolver.
    Set-Item -LiteralPath Function:Resolve-ProofWorkRoot -Value $resolveFixtureWorkRoot
}
function Invoke-HexPreparationTool([string]$Image, [string[]]$Arguments, [string]$Directory, [int]$Limit) {
    if ($Limit -le 0 -or ![IO.Directory]::Exists($Directory)) { throw 'unbounded tool' }
    $venv = Join-Path $Directory 'venv'
    $venvPython = Join-Path $venv 'Scripts\python.exe'
    if ($Arguments[1] -ceq '-c') {
        Add-FixtureStep 'python'
        $expectedVersion = 'import sys; sys.exit(sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 11))'
        if ($Image -cne $env:HEX_ENTRY_FIXTURE_PYTHON -or $Arguments.Count -ne 3 -or $Arguments[0] -cne '-I' -or
            $Arguments[2] -cne $expectedVersion) { throw 'wrong version check' }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'python_version') { throw 'hex-proof-output-canary' }
    } elseif ($Arguments[2] -ceq 'venv') {
        Add-FixtureStep 'venv'
        if ($Image -cne $env:HEX_ENTRY_FIXTURE_PYTHON -or
            ($Arguments -join '|') -cne "-I|-m|venv|$venv") { throw 'wrong venv invocation' }
    } elseif ($Arguments[2] -ceq 'pip') {
        Add-FixtureStep 'pip'
        $expectedPip = '-I', '-m', 'pip', '--isolated', 'install', '--quiet', '--no-input', '--disable-pip-version-check',
            '--index-url', 'https://pypi.org/simple', '--require-hashes', '--only-binary', ':all:',
            '-r', (Join-Path $PSScriptRoot 'hex_prepare_speech_requirements.txt')
        if ($Image -cne $venvPython -or ($Arguments -join '|') -cne ($expectedPip -join '|')) { throw 'wrong lock invocation' }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'lock_refusal') { throw 'hex-proof-output-canary' }
    } elseif ($Arguments[0] -ceq '-I') {
        Add-FixtureStep 'speech'
        if ($Image -cne $venvPython -or $Arguments.Count -ne 3 -or
            $Arguments[1] -cne (Join-Path $PSScriptRoot 'hex_prepare_speech.py') -or
            [IO.File]::ReadAllText((Join-Path $Arguments[2] 'fleurs-en-us-test.tar.gz')) -cne 'archive') { throw 'wrong speech invocation' }
        if ($env:HEX_ENTRY_FIXTURE_CASE -ceq 'speech_refusal') { throw 'hex-proof-output-canary' }
        $wav = Join-Path $Arguments[2] 'public-audio.wav'
        if ($runFixtureChild) {
            if ($Limit -ne 150000) { throw 'wrong speech deadline' }
            $code = @"
import os, sys, time
from pathlib import Path
Path(sys.argv[1]).write_text("partial")
Path(sys.argv[2]).write_text(str(os.getpid()))
sys.stderr.write("hex-proof-output-canary\n")
if sys.argv[3] == "speech_startup":
    import hex_proof_intentionally_missing_module
time.sleep(60)
"@
            $argsForChild = '-I', '-B', '-c', $code, $wav, $env:HEX_ENTRY_FIXTURE_PID, $env:HEX_ENTRY_FIXTURE_CASE
            return & $runFixtureChild $env:HEX_ENTRY_FIXTURE_REAL_PYTHON $argsForChild $Directory 5000
        }
        $wavText = switch -CaseSensitive ($env:HEX_ENTRY_FIXTURE_CASE) {
            'wav_size' { 'short' }
            'wav_digest' { 'change' }
            default { 'speech' }
        }
        [IO.File]::WriteAllText($wav, $wavText)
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

    $speechSteps = 'load archive python venv pip speech'
    $allSteps = "$speechSteps wav artifacts model installer observe"
    $beforeModel = 'load archive_http' + (' hex_http' * 6)
    $composedSteps = "$beforeModel model_http hex_http installer_signature"
    $seededSteps = "$composedSteps observe limits"
    $startupSteps = "$seededSteps startup_polls"
    $captureSteps = "$seededSteps capture_polls"
    $cases = [ordered]@{
        protected_main = @('', $allSteps)
        release_excluded = @('input', '')
        pull_request_excluded = @('input', '')
        absent_actions = @('input', '')
        self_hosted = @('input', '')
        unprotected_main = @('input', '')
        other_ref = @('input', '')
        wrong_sha = @('input', '')
        checkout_timeout = @('input', '')
        checkout_stdout = @('input', '')
        checkout_stderr = @('input', '')
        checkout_malformed = @('input', '')
        loader_boundary = @('load', 'load')
        tool_loader_boundary = @('load', 'load')
        archive_refusal = @('archive', 'load archive')
        python_version = @('python', 'load archive python')
        lock_refusal = @('python', 'load archive python venv pip')
        speech_refusal = @('speech', $speechSteps)
        speech_startup = @('speech', $speechSteps)
        speech_timeout = @('speech', $speechSteps)
        wav_size = @('speech', "$speechSteps wav")
        wav_digest = @('speech', "$speechSteps wav")
        artifact_refusal = @('artifacts', "$speechSteps wav artifacts")
        model_failure_canaries = @('model.pin_or_staging', "$speechSteps wav artifacts model")
        model_wrong_error_family = @('model.pin_or_staging', "$speechSteps wav artifacts model")
        installer_refusal = @('installer', "$speechSteps wav artifacts model installer")
        sanitized_observation = @('verify-install', $allSteps)
        ready_unlisted_state = @('observe', $allSteps)
        ready_unlisted_capture_state = @('observe', $allSteps)
        ready_trailing_text = @('observe', $allSteps)
        ready_unlisted_code = @('observe', $allSteps)
        ready_unlisted_field = @('observe', $allSteps)
        ready_unlisted_listener_field = @('observe', $allSteps)
        ready_listener_trailing_text = @('observe', $allSteps)
        ready_exit_overflow = @('observe', $allSteps)
        ready_exit_three = @('observe', $allSteps)
        ready_exit_legacy = @('observe', $allSteps)
        ready_exit_max = @('ready.status_command (4294967295; code=unknown)', $allSteps)
        wrong_mode = @('observe', $allSteps)
        wrong_status = @('observe', $allSteps)
        unverified_seed = @('observe', $allSteps)
        untyped_seed = @('observe', $allSteps)
        capture_marker_missing = @('observe', $allSteps)
        capture_marker_true = @('observe', $allSteps)
        capture_marker_string = @('observe', $allSteps)
        capture_marker_empty = @('observe', $allSteps)
        capture_marker_null = @('observe', $allSteps)
        cleanup_blocked = @('cleanup.root.sharing_violation', $allSteps)
        cleanup_readonly = @('cleanup.root.access_denied', $allSteps)
        cleanup_missing_root = @('cleanup.root.path_not_found', "$allSteps removed_owned_root")
        cleanup_prior_failure = @('verify-install', $allSteps, 'Hex pair qualification failed: verify-install.')
        cleanup_residue_root = @('cleanup.root.io_generic.root.readonly_dir', $allSteps)
        cleanup_residue_nested = @('cleanup.root.io_generic.proof.readonly_dir', $allSteps)
        cleanup_residue_throws = @('cleanup.root.io_generic', "$allSteps inspect")
        cleanup_residue_unlisted = @('cleanup.root.io_generic', "$allSteps inspect")
        cleanup_residue_unknown_part = @('cleanup.root.io_generic', "$allSteps inspect")
        cleanup_residue_multiple = @('cleanup.root.io_generic', "$allSteps inspect")
        cleanup_residue_prior = @('verify-install', $allSteps, 'Hex pair qualification failed: verify-install.')
        cleanup_residue_forged = @('observe', $allSteps, 'Hex pair qualification failed: cleanup.root.io_generic.proof.readonly_dir.')
        cleanup_shell_attrs = @('cleanup.root.shell_attrs', $allSteps)
        cleanup_shell_prior = @('verify-install', $allSteps, 'Hex pair qualification failed: verify-install.')
        cleanup_shell_forged = @('observe', $allSteps, 'Hex pair qualification failed: cleanup.root.shell_attrs.')
        composed_shell_existing_leaf = @('admit', "$composedSteps observe shell_collision limits shell_collision_refused")
        composed_archive = @('archive.digest', 'load archive_http')
        composed_model = @('model.digest', "$beforeModel model_http")
        composed_installer = @('installer', $composedSteps)
        composed_evidence = @('evidence', $seededSteps)
        composed_seed_identity = @('input', "$composedSteps observe")
        composed_seed_path_wrong = @('input', "$composedSteps observe seed_path_prepared")
        composed_seed_path_missing = @('input', "$composedSteps observe seed_path_prepared")
        composed_seed_path_short = @('input', "$composedSteps observe seed_path_prepared")
        composed_seed_path_reparse = @('input', "$composedSteps observe seed_path_prepared")
        composed_unverified_seed = @('final', $seededSteps)
        composed_untyped_seed = @('final', $seededSteps)
        composed_ready_launch_setup = @('ready.launch', $seededSteps)
        composed_ready_launch = @('ready.launch', $seededSteps)
        composed_ready_status_exit = @('ready.status_command (7; code=json)', $seededSteps)
        composed_ready_status_unknown = @('ready.status_command (unknown)', $seededSteps)
        composed_ready_reply = @('ready.reply (field=pid; last=unknown)', $seededSteps)
        composed_ready_reply_error = @('ready.reply (field=error; last=preparing)', $seededSteps)
        composed_ready_reply_uninstalled = @('ready.reply (field=model.installed; last=preparing)', $seededSteps)
        composed_ready_reply_unknown = @('ready.reply (field=unknown; last=preparing)', $seededSteps)
        composed_ready_expired = @('ready.expired (last=preparing)', $seededSteps)
        composed_startup_recovers = @('', $startupSteps)
        composed_startup_expires = @('ready.expired (last=not-ready)', $startupSteps)
        composed_startup_transport = @('ready.status_command (1; code=transport)', $startupSteps)
        composed_startup_mismatch = @('ready.status_command (1; code=version-mismatch)', $startupSteps)
        composed_startup_unknown = @('ready.status_command (1; code=unknown)', $startupSteps)
        composed_startup_nul = @('ready.status_command (1; code=unknown)', $startupSteps)
        composed_startup_json = @('ready.status_command (1; code=json)', $startupSteps)
        composed_startup_multiple_json = @('ready.status_command (1; code=json)', $startupSteps)
        composed_startup_wrong_protocol = @('ready.status_command (1; code=not-ready)', $startupSteps)
        composed_startup_wrong_status = @('ready.status_command (1; code=unknown)', $startupSteps)
        composed_startup_wrong_message = @('ready.status_command (1; code=not-ready)', $startupSteps)
        composed_startup_wrong_exit = @('ready.status_command (7; code=not-ready)', $startupSteps)
        composed_capture_recovers = @('', $captureSteps)
        composed_capture_expires = @('ready.expired (last=capture-unknown)', $captureSteps)
        composed_capture_relaunch_expires = @('relaunch', $captureSteps)
        composed_capture_recording = @('ready.reply (field=capture.state; last=unknown)', $captureSteps)
        composed_capture_unknown_then_recording = @('ready.reply (field=capture.state; last=capture-unknown)', $captureSteps)
        composed_capture_transcribing = @('ready.reply (field=capture.state; last=unknown)', $captureSteps)
        composed_capture_unlisted = @('ready.reply (field=capture.state; last=unknown)', $captureSteps)
        composed_capture_pid = @('ready.reply (field=pid; last=unknown)', $captureSteps)
        composed_capture_model_error = @('ready.reply (field=error; last=unknown)', $captureSteps)
        composed_listener_running = @('ready.reply (field=listener.running; last=unknown)', "$seededSteps listener_status_reached")
        composed_listener_running_relaunch = @('relaunch', "$seededSteps listener_status_reached")
        composed_success = @('', "$seededSteps shell_dirs")
    }
    foreach ($token in 'stop', 'processes', 'files', 'job') {
        $cases["cleanup_forward_$token"] = @("cleanup.$token", $allSteps, "Hex pair qualification failed: cleanup.$token.")
    }
    $rejectedCleanup = @('cleanup.unlisted.', 'cleanup.root.unlisted.', 'cleanup.stop. hex-proof-output-canary', "cleanup.stop.`n")
    for ($i = 0; $i -lt $rejectedCleanup.Count; $i++) {
        $cases["cleanup_reject_$i"] = @('observe', $allSteps, "Hex pair qualification failed: $($rejectedCleanup[$i])")
    }
    $cases.cleanup_reject_root = @('observe', $allSteps, 'Hex pair qualification failed: cleanup.root.other.')
    foreach ($reason in 'path_not_found', 'file_not_found', 'cant_access', 'delete_pending', 'invalid_name',
        'invalid_parameter', 'io_generic', 'io_other', 'non_io') {
        $cases["cleanup_reject_root_$reason"] = @('observe', $allSteps, "Hex pair qualification failed: cleanup.root.$reason.")
    }
    $cleanedSeedRuns = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($case in $cases.Keys) {
        $expected, $steps, $cleanupMessage = $cases[$case]
        $readonlyDirectory = $case -clike 'cleanup_residue_*' -and $case -cne 'cleanup_residue_forged'
        $blockDeletion = $readonlyDirectory -or $case -cin 'cleanup_blocked', 'cleanup_readonly', 'cleanup_prior_failure'
        $shellFixture = $case -cin 'cleanup_shell_attrs', 'cleanup_shell_prior', 'composed_shell_existing_leaf', 'composed_success'
        [IO.File]::WriteAllText($traceFile, '')
        [IO.File]::Delete($shellPathNote)
        [IO.File]::Delete($pidFile)
        $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
        $start.UseShellExecute = $false
        $start.RedirectStandardOutput = $true
        $start.RedirectStandardError = $true
        foreach ($arg in '-NoProfile', '-NonInteractive', '-OutputFormat', 'Text', '-File', $entry, '-PythonExe', $python) {
            $start.ArgumentList.Add($arg)
        }
        $start.Environment['RUNNER_TEMP'] = $root
        $start.Environment['GITHUB_ACTIONS'] = 'true'
        if ($case -ceq 'absent_actions') { $null = $start.Environment.Remove('GITHUB_ACTIONS') }
        $start.Environment['RUNNER_ENVIRONMENT'] = if ($case -ceq 'self_hosted') { 'self-hosted' } else { 'github-hosted' }
        $start.Environment['GITHUB_EVENT_NAME'] = switch -CaseSensitive ($case) {
            'release_excluded' { 'push' }
            'pull_request_excluded' { 'pull_request' }
            default { 'workflow_dispatch' }
        }
        $start.Environment['GITHUB_REF'] = if ($case -ceq 'other_ref') { 'refs/heads/topic' } else { 'refs/heads/main' }
        $start.Environment['GITHUB_REF_PROTECTED'] = if ($case -ceq 'unprotected_main') { 'false' } else { 'true' }
        $start.Environment['GITHUB_SHA'] = if ($case -ceq 'wrong_sha') { 'f' * 40 } else { $sha }
        $start.Environment['HEX_ENTRY_FIXTURE_TRACE'] = $traceFile
        $start.Environment['HEX_ENTRY_FIXTURE_SHELL_PATH'] = $shellPathNote
        $start.Environment['HEX_ENTRY_FIXTURE_PYTHON'] = $python
        $start.Environment['HEX_ENTRY_FIXTURE_REAL_PYTHON'] = $realPython
        $start.Environment['HEX_ENTRY_FIXTURE_TOOLS'] = $PSScriptRoot
        $start.Environment['HEX_ENTRY_FIXTURE_PID'] = $pidFile
        $start.Environment['HEX_ENTRY_FIXTURE_CASE'] = $case
        if ($cleanupMessage) { $start.Environment['HEX_ENTRY_FIXTURE_CLEANUP_MESSAGE'] = $cleanupMessage }
        if ($case -clike 'checkout_*') { $start.Environment['PATH'] = "$suite;$env:PATH" }
        $child = $null
        try {
            $cleanupReady = $cleanupLocked = $cleanupGuard = $cleanupRoot = $originalAttributes = $attributePath = $null
            try {
                if ($blockDeletion) {
                    $signalName = 'HexPrepareFixture-' + [guid]::NewGuid().ToString('N')
                    $start.Environment['HEX_ENTRY_FIXTURE_CLEANUP'] = $signalName
                    $cleanupReady = [Threading.EventWaitHandle]::new($false, 'ManualReset', "$signalName-ready")
                    $cleanupLocked = [Threading.EventWaitHandle]::new($false, 'ManualReset', "$signalName-locked")
                }
                $child = [Diagnostics.Process]::Start($start)
                $stdout = $child.StandardOutput.ReadToEndAsync()
                $stderr = $child.StandardError.ReadToEndAsync()
                if ($cleanupReady) {
                    if (!$cleanupReady.WaitOne(10000)) { throw 'FAIL prepare.entry.cleanup_blocked observer did not signal' }
                    $stages = [IO.Directory]::GetDirectories($root, 'hex-prepare-*')
                    if ($stages.Length -ne 1 -or [IO.Path]::GetDirectoryName($stages[0]) -ine $root -or
                        ([IO.File]::GetAttributes($stages[0]) -band [IO.FileAttributes]::ReparsePoint)) {
                        throw 'FAIL prepare.entry.cleanup_blocked owned stage'
                    }
                    $cleanupRoot = $stages[0]
                    $lockedFile = Join-Path $cleanupRoot 'inputs/HexSetup.exe'
                    if ($readonlyDirectory -or $case -ceq 'cleanup_readonly') {
                        $attributePath = switch -CaseSensitive ($case) {
                            'cleanup_readonly' { $lockedFile }
                            'cleanup_residue_nested' { [IO.Directory]::CreateDirectory((Join-Path $cleanupRoot 'proof/hex-proof-path-canary')).FullName }
                            default { $cleanupRoot }
                        }
                        $originalAttributes = [IO.File]::GetAttributes($attributePath)
                        [IO.File]::SetAttributes($attributePath, ($originalAttributes -bor [IO.FileAttributes]::ReadOnly))
                    } else { $cleanupGuard = [IO.File]::Open($lockedFile, 'Open', 'Read', 'None') }
                    $null = $cleanupLocked.Set()
                }
                if (!$child.WaitForExit(30000)) { $child.Kill($true); $child.WaitForExit(); throw "FAIL prepare.entry.$case timeout" }
                $rawOut = $stdout.GetAwaiter().GetResult()
                $rawErr = $stderr.GetAwaiter().GetResult()
                if (($readonlyDirectory -and ![IO.Directory]::Exists($attributePath)) -or
                    ($blockDeletion -and !$readonlyDirectory -and ![IO.File]::Exists($lockedFile))) { throw "FAIL prepare.entry.$case missing residue" }
            } finally {
                if ($cleanupGuard) { $cleanupGuard.Dispose() }
                if ($cleanupLocked) { $cleanupLocked.Dispose() }
                if ($cleanupReady) { $cleanupReady.Dispose() }
                if (($blockDeletion -or $shellFixture) -and $child -and !$child.HasExited) { $child.Kill($true); $child.WaitForExit() }
                if ($null -ne $originalAttributes -and (Test-Path -LiteralPath $attributePath)) {
                    [IO.File]::SetAttributes($attributePath, $originalAttributes)
                }
                if ($cleanupRoot -and [IO.Directory]::Exists($cleanupRoot)) { [IO.Directory]::Delete($cleanupRoot, $true) }
            }
            $out = $rawOut.Trim()
            $err = $rawErr.Trim()
            if ($case -ceq 'composed_shell_existing_leaf') {
                $existing = Read-FixtureShellWorkspace
                $programs = Join-Path $existing 'profile\AppData\Roaming\Microsoft\Windows\Start Menu\Programs'
                if (![IO.Directory]::Exists($programs) -or !([IO.File]::GetAttributes($programs) -band [IO.FileAttributes]::ReadOnly)) {
                    throw 'FAIL prepare.entry.composed_shell_existing_leaf ownership'
                }
                Remove-FixtureShellStage $existing
            }
            $actualSteps = [IO.File]::ReadAllText($traceFile).Trim()
            $residue = @([IO.Directory]::GetFileSystemEntries($root) | ForEach-Object { [IO.Path]::GetFileName($_) })
            if ($actualSteps -cne $steps -or $residue.Length) {
                $traceState = if ($actualSteps -cne $steps) { 'mismatch' } else { 'ok' }
                throw ("FAIL prepare.entry.$case ordering or cleanup trace=$traceState expected_trace=<$steps> " +
                    "actual_trace=<$actualSteps> residue_count=$($residue.Length) residue=<$($residue -join '|')>")
            }
            if ($case -clike 'checkout_*' -or $case -cin 'speech_startup', 'speech_timeout') {
                [int]$childPid = 0
                if (![IO.File]::Exists($pidFile) -or ![int]::TryParse([IO.File]::ReadAllText($pidFile), [ref]$childPid) -or
                    $childPid -le 0 -or (Get-Process -Id $childPid -ErrorAction SilentlyContinue)) {
                    throw "FAIL prepare.entry.$case child did not start and exit"
                }
            }
            if ($case -clike 'checkout_*') {
                $maximum = if ($case -ceq 'checkout_timeout') { 6500 } else { 3500 }
                $elapsed = ([DateTime]::UtcNow - [IO.File]::GetLastWriteTimeUtc($pidFile)).TotalMilliseconds
                if ($elapsed -gt $maximum) { throw "FAIL prepare.entry.$case worker bound" }
            }
            if ($expected) {
                $expectedMessage = if ($expected -clike 'model.*') { "Hex model acquisition failed: $($expected.Substring('model.'.Length))." }
                    else { "Hex installer preparation failed: $expected." }
                if ($child.ExitCode -ne 1 -or $out -or $err -cne $expectedMessage) {
                    throw "FAIL prepare.entry.$case fixed failure"
                }
                if ($case -cin 'composed_model', 'model_failure_canaries', 'model_wrong_error_family', 'composed_ready_expired',
                    'unverified_seed', 'untyped_seed', 'composed_unverified_seed', 'composed_untyped_seed' -or
                    $case -clike 'composed_seed_path_*' -or $case -clike 'composed_ready_reply*' -or
                    $case -clike 'composed_startup_*' -or $case -clike 'ready_exit_*' -or
                    $case -clike 'composed_capture_*' -or $case -clike 'composed_listener_*' -or $case -clike 'capture_marker_*' -or
                    $case -clike 'cleanup_*' -or $case -ceq 'composed_shell_existing_leaf' -or
                    $case -cin 'ready_unlisted_field', 'ready_unlisted_code', 'ready_unlisted_capture_state', 'ready_unlisted_listener_field',
                    'ready_listener_trailing_text') {
                    $fixedLine = '\A' + [regex]::Escape($expectedMessage) + '\r?\n\z'
                    if ($rawOut.Length -or $rawErr -cnotmatch $fixedLine) { throw "FAIL prepare.entry.$case exact streams" }
                }
            } else {
                if ($child.ExitCode -ne 0 -or $err) { throw "FAIL prepare.entry.$case result" }
                if ($case -cin 'composed_success', 'composed_startup_recovers', 'composed_capture_recovers') {
                    $projection = [IO.File]::ReadAllText((Join-Path $suite 'projection.json')) | ConvertFrom-Json -AsHashtable
                    Assert-HexManifest (Read-SeededPreparationOutput $rawOut) $projection 'preparation projection'
                    foreach ($badFrame in ("`n$rawOut", $out, "$rawOut`n", "$rawOut$rawOut")) {
                        $accepted = $false
                        try {
                            $null = Read-SeededPreparationOutput $badFrame
                            $accepted = $true
                        } catch {
                            if ($_.Exception.Message -cnotin 'Invalid seeded preparation output framing.', 'Invalid Hex proof JSON.') { throw }
                        }
                        if ($accepted) { throw 'FAIL prepare.seeded_stdout_framing' }
                    }
                    if ($rawErr.Length -or $out -match 'https?://|[a-z]:\\|[?&]sig=|hex-proof-(path|output)-canary') {
                        throw 'FAIL prepare.seeded_public_output'
                    }
                } else {
                    $record = $out | ConvertFrom-Json -AsHashtable
                    if ($record.Count -ne 5 -or $record.mode -cne 'prepare' -or $record.status -cne 'prepared' -or $record.seed_verified -cne $true -or
                        $record.capture_exercised -isnot [bool] -or $record.capture_exercised -or
                        $record.sidenote_source_commit -cne $sha) { throw "FAIL prepare.entry.$case projection" }
                }
            }
            if ($case -ceq 'composed_model') { 'ok prepare.model_failure_no_launch' }
            if ($case -ceq 'composed_success') {
                'ok prepare.model_acquisition_order'
                'ok prepare.readiness_limits_unchanged'
                'ok prepare.seeded_composed_success'
                'ok prepare.seeded_stdout_framing'
                'ok prepare.entry.composed_listener_off'
                $null = $cleanedSeedRuns.Add($case)
            }
            if ($case -ceq 'composed_ready_expired') {
                'ok prepare.seeded_expired'
                $null = $cleanedSeedRuns.Add($case)
            }
            "ok prepare.entry.$case"
        } catch {
            $caseFailure = $_
            if ([IO.File]::Exists($shellPathNote)) {
                try { Remove-FixtureShellStage (Read-FixtureShellWorkspace) }
                catch { [Console]::Error.WriteLine('FAIL prepare.shell_entry_teardown') }
            }
            throw $caseFailure
        } finally { if ($child) { $child.Dispose() } }
    }
    'ok prepare.entry.cleanup_forwarding'
    'ok prepare.entry.cleanup_rejects_unlisted'
    'ok prepare.entry.cleanup_exact_streams'
    $accessCanary = 'Access is denied: hex-proof-path-canary delete pending'
    $sharingCanary = 'Sharing violation: The process cannot access the file because it is being used by another process. hex-proof-path-canary'
    foreach ($row in @(
        @('access_type', 'access_denied', [UnauthorizedAccessException]),
        @('access_hresult', 'access_denied', [IO.IOException], 0x80070005),
        @('sharing_hresult', 'sharing_violation', [IO.IOException], 0x80070020),
        @('sharing_non_io', 'sharing_violation', [Exception], 0x80070020),
        @('not_empty_hresult', 'not_empty', [IO.IOException], 0x80070091),
        @('long_type', 'path_too_long', [IO.PathTooLongException]),
        @('long_hresult', 'path_too_long', [IO.IOException], 0x800700CE),
        @('path_type', 'path_not_found', [IO.DirectoryNotFoundException]),
        @('path_hresult', 'path_not_found', [IO.IOException], 0x80070003),
        @('file_type', 'file_not_found', [IO.FileNotFoundException]),
        @('file_hresult', 'file_not_found', [IO.IOException], 0x80070002),
        @('cant_access', 'cant_access', [IO.IOException], 0x80070780),
        @('delete_pending', 'delete_pending', [IO.IOException], 0x8007012F),
        @('invalid_name', 'invalid_name', [IO.IOException], 0x8007007B),
        @('invalid_parameter', 'invalid_parameter', [IO.IOException], 0x80070057),
        @('io_generic', 'io_generic', [IO.IOException], 0x80131620),
        @('io_generic_non_io', 'non_io', [SystemException], 0x80131620),
        @('io_generic_default', 'io_generic', [IO.IOException]),
        @('io_other', 'io_other', [IO.IOException], 0x80040020),
        @('wrong_delete_pending', 'io_other', [IO.IOException], 0x80070138),
        @('cancelled', 'non_io', [OperationCanceledException]),
        @('argument', 'non_io', [ArgumentException]),
        @('argument_null', 'non_io', [ArgumentNullException]),
        @('other', 'other', [Exception])
    )) {
        $name, $reason, $type, $hresult = $row
        foreach ($canary in $accessCanary, $sharingCanary) {
            $fault = if ($type -eq [IO.IOException] -and $null -ne $hresult) { $type::new($canary, $hresult) }
                elseif ($name -ceq 'io_generic_default') { $type::new() }
                else { $type::new($canary) }
            # The typed cases must take precedence over a conflicting HRESULT.
            if ($name -clike '*_type') { $fault.HResult = 0x80070020 }
            elseif ($type -ne [IO.IOException] -and $null -ne $hresult) { $fault.HResult = $hresult }
            foreach ($depth in 0..2) {
                $classified = @(Get-ProofRootCleanupReason $fault)
                if ($classified.Count -ne 1 -or $classified[0] -cne $reason) { throw "FAIL prepare.entry.cleanup_reason_$name (depth=$depth)" }
                if ($depth -lt 2) { $fault = [Management.Automation.MethodInvocationException]::new($canary, $fault) }
            }
        }
        "ok prepare.entry.cleanup_reason_$name"
    }
    'ok prepare.entry.cleanup_reason_classes'
    $sample = Join-Path $root 'hex-proof-path-canary'
    $junction = Join-Path $sample 'proof'
    $target = Join-Path $suite 'residue-target'
    $targetChild = [IO.Directory]::CreateDirectory((Join-Path $target 'nested')).FullName
    $attributes = [IO.File]::GetAttributes($targetChild)
    $originalAcl = $fileAttributes = $null
    $readonlyFile = Join-Path $sample 'CHILD-PROFILE/readonly-canary'
    try {
        [IO.File]::SetAttributes($targetChild, ($attributes -bor [IO.FileAttributes]::ReadOnly))
        $cases = [ordered]@{ missing = 'none.unknown'; empty = 'none.unknown'; normal = 'child_profile.unknown'
            reparse_root = 'unknown.unknown'; reparse_child = 'proof.unknown'
            budget = 'unknown.unknown'; inaccessible = 'unknown.unknown' }
        foreach ($name in $cases.Keys) {
            $inspect = $sample
            switch -CaseSensitive ($name) {
                'empty' { $null = [IO.Directory]::CreateDirectory($sample) }
                'normal' {
                    $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($readonlyFile))
                    [IO.File]::WriteAllText($readonlyFile, '')
                    $fileAttributes = [IO.File]::GetAttributes($readonlyFile)
                    [IO.File]::SetAttributes($readonlyFile, ($fileAttributes -bor [IO.FileAttributes]::ReadOnly))
                }
                'reparse_root' {
                    [IO.Directory]::Delete((Join-Path $sample 'CHILD-PROFILE'))
                    $null = New-Item -ItemType Junction -Path $junction -Target $target
                    $inspect = $junction
                }
                'budget' { foreach ($i in 1..129) { [IO.File]::WriteAllText((Join-Path $sample "file-$i"), '') } }
                'inaccessible' {
                    $inspect = $target
                    $originalAcl = Get-Acl -LiteralPath $target
                    $restricted = Get-Acl -LiteralPath $target
                    $everyone = [Security.Principal.SecurityIdentifier]::new('S-1-1-0')
                    $restricted.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($everyone, 'ListDirectory', 'Deny'))
                    Set-Acl -LiteralPath $target -AclObject $restricted
                }
            }
            $residue = @(Get-ProofRootCleanupResidual $inspect)
            if ($residue.Count -ne 1 -or $residue[0] -cne $cases[$name]) { throw "FAIL prepare.entry.cleanup_observation_$name" }
            if ($name -ceq 'normal') {
                [IO.File]::SetAttributes($readonlyFile, $fileAttributes)
                [IO.File]::Delete($readonlyFile)
            }
            "ok prepare.entry.cleanup_observation_$name"
        }
    } finally {
        if ($originalAcl) { Set-Acl -LiteralPath $target -AclObject $originalAcl }
        if ($null -ne $fileAttributes -and [IO.File]::Exists($readonlyFile)) { [IO.File]::SetAttributes($readonlyFile, $fileAttributes) }
        [IO.File]::SetAttributes($targetChild, $attributes)
        if ([IO.Directory]::Exists($junction)) { [IO.Directory]::Delete($junction) }
        if ([IO.Directory]::Exists($sample)) { [IO.Directory]::Delete($sample, $true) }
    }
    if ([IO.Directory]::GetFileSystemEntries($root).Length) { throw 'FAIL prepare.entry.cleanup_observation_teardown' }
    if ($cleanedSeedRuns.Contains('composed_success') -and $cleanedSeedRuns.Contains('composed_ready_expired')) {
        'ok prepare.seeded_cleanup'
    }

    . (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1')
    $shellProbe = Join-Path $tools 'shell-programs.ps1'
    [IO.File]::WriteAllText($shellProbe, @'
$ErrorActionPreference = 'Stop'
try {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class ProofShellFolder {
    [DllImport("shell32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    public static extern int SHGetFolderPathW(IntPtr owner, int folder, IntPtr token, uint flags, StringBuilder path);
}
"@
    $path = [Text.StringBuilder]::new(260)
    $zero = [IntPtr]::Zero
    $expected = Join-Path $env:USERPROFILE 'AppData\Roaming\Microsoft\Windows\Start Menu\Programs'
    $programs = 0x0002
    $status = [ProofShellFolder]::SHGetFolderPathW($zero, $programs, $zero, 0, $path)
    if ($status -ne 0) {
        $preview = [ProofShellFolder]::SHGetFolderPathW($zero, ($programs -bor 0x4000), $zero, 0, $path)
        if ($preview -ne 0) { [Console]::Write('resolve'); return }
        if (!$expected.Equals($path.ToString(), [StringComparison]::OrdinalIgnoreCase)) { [Console]::Write('path'); return }
        $status = [ProofShellFolder]::SHGetFolderPathW($zero, ($programs -bor 0x8000), $zero, 0, $path)
    }
    if ($status -ne 0) { [Console]::Write('resolve'); return }
    if (!$expected.Equals($path.ToString(), [StringComparison]::OrdinalIgnoreCase)) { [Console]::Write('path'); return }
    [Console]::Write('matched')
} catch { [Console]::Write('resolve') }
'@)
    $shellWork = Open-ProofWorkspace $root
    $menu = Join-Path $shellWork.Profile 'AppData\Roaming\Microsoft\Windows\Start Menu'
    $programs = Join-Path $menu 'Programs'
    $readOnly = [IO.FileAttributes]::ReadOnly
    $shellAttributes = @{}
    $descendant = Join-Path $programs 'fixture-descendant'
    $descendantAttributes = $null
    $shellStep = 'resolve'
    $shellFailure = $null
    try {
        $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
        $start.WorkingDirectory = $shellWork.Run
        foreach ($arg in '-NoProfile', '-NonInteractive', '-File', $shellProbe) { $start.ArgumentList.Add($arg) }
        $start.Environment.Clear()
        foreach ($item in (Get-ProofEnvironment $shellWork).GetEnumerator()) { $start.Environment[$item.Key] = $item.Value }
        $reply = Invoke-HexProofWorker $start 30000 4KB 4KB -RetainStderr
        if ($reply.Output -ceq 'path') { $shellStep = 'path' }
        if ($reply.Error -or $reply.Output -cne 'matched') { throw 'Shell folder witness failed.' }
        'ok prepare.shell_path'
        foreach ($folder in $programs, $menu) {
            $shellStep = if ($folder -ceq $programs) { 'programs_readonly' } else { 'menu_readonly' }
            if ([IO.Directory]::Exists($folder)) {
                Assert-ProofChain $folder
                $shellAttributes[$folder] = [IO.File]::GetAttributes($folder)
            }
        }
        foreach ($folder in $programs, $menu) {
            $shellStep = if ($folder -ceq $programs) { 'programs_readonly' } else { 'menu_readonly' }
            if (!($shellAttributes[$folder] -band $readOnly)) { throw 'Missing read-only directory.' }
            $ini = Join-Path $folder 'desktop.ini'
            if ([IO.File]::Exists($ini)) { Assert-ProofChain $ini }
            "ok prepare.shell_$shellStep"
        }
        $shellStep = 'original_delete'
        $deleteReason = $null
        try { [IO.Directory]::Delete($shellWork.Root, $true) }
        catch {
            if ($_.Exception.GetBaseException().GetType() -eq [IO.IOException]) {
                $deleteReason = Get-ProofRootCleanupReason $_.Exception
            }
        }
        if ($deleteReason -cne 'io_generic') { throw 'Wrong recursive delete result.' }
        'ok prepare.shell_original_delete'
        $shellStep = 'normalized_delete'
        $shellAttributes[$programs] = $shellAttributes[$programs] -bor [IO.FileAttributes]::Hidden -bor [IO.FileAttributes]::System
        [IO.File]::SetAttributes($programs, $shellAttributes[$programs])
        $null = [IO.Directory]::CreateDirectory($descendant)
        $descendantAttributes = [IO.File]::GetAttributes($descendant)
        $descendantReadOnly = $descendantAttributes -bor $readOnly
        [IO.File]::SetAttributes($descendant, $descendantReadOnly)
        Clear-ProofShellDirectoryReadOnly $shellWork.Root
        foreach ($folder in $programs, $menu) {
            if ([IO.File]::GetAttributes($folder) -ne ($shellAttributes[$folder] -band (-bnot $readOnly))) { throw 'Unexpected attribute change.' }
        }
        if ([IO.File]::GetAttributes($descendant) -ne $descendantReadOnly) { throw 'Descendant attributes changed.' }
        [IO.File]::SetAttributes($descendant, $descendantAttributes)
        [IO.Directory]::Delete($shellWork.Root, $true)
        if ([IO.Directory]::Exists($shellWork.Root)) { throw 'Proof workspace remains.' }
        'ok prepare.shell_normalized_delete'
    } catch { $shellFailure = "FAIL prepare.shell_$shellStep" }
    finally {
        try {
            if ($null -ne $descendantAttributes -and [IO.Directory]::Exists($descendant)) {
                Assert-ProofChain $descendant
                [IO.File]::SetAttributes($descendant, $descendantAttributes)
            }
            Clear-FixtureShellReadOnly $shellWork.Profile
            if ([IO.Directory]::Exists($shellWork.Root)) { [IO.Directory]::Delete($shellWork.Root, $true) }
        } catch {
            if (!$shellFailure) { $shellFailure = 'FAIL prepare.shell_witness_teardown' }
            else { [Console]::Error.WriteLine('FAIL prepare.shell_witness_teardown') }
        }
    }
    if ($shellFailure) { throw $shellFailure }
    foreach ($case in 'unexpected_dir', 'readonly_file', 'reparse') {
        $testRoot = [IO.Directory]::CreateDirectory((Join-Path $root $case)).FullName
        $original = @{}
        $junction = $null
        try {
            $work = Open-ProofWorkspace ([IO.Directory]::CreateDirectory((Join-Path $testRoot 'proof')).FullName)
            $menu = Join-Path $work.Profile 'AppData\Roaming\Microsoft\Windows\Start Menu'
            $programs = Join-Path $menu 'Programs'
            $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($menu))
            $canary = switch -CaseSensitive ($case) {
                'unexpected_dir' { [IO.Directory]::CreateDirectory((Join-Path $work.Profile 'unexpected')).FullName }
                'readonly_file' {
                    $null = [IO.Directory]::CreateDirectory($programs)
                    $ini = Join-Path $programs 'desktop.ini'
                    [IO.File]::WriteAllText($ini, 'fixture')
                    $ini
                }
                'reparse' {
                    $outside = [IO.Directory]::CreateDirectory((Join-Path $testRoot 'outside')).FullName
                    $outsidePrograms = [IO.Directory]::CreateDirectory((Join-Path $outside 'Programs')).FullName
                    $junction = $menu
                    $null = New-Item -ItemType Junction -Path $junction -Target $outside
                    $outside
                    $outsidePrograms
                }
            }
            foreach ($path in $canary) {
                $original[$path] = [IO.File]::GetAttributes($path)
                [IO.File]::SetAttributes($path, ($original[$path] -bor $readOnly))
            }
            $refused = $false
            try { Clear-ProofShellDirectoryReadOnly $work.Root }
            catch {
                if ($_.Exception.Message -cne 'Invalid proof shell directory.') { throw }
                $refused = $true
            }
            if ($refused -ne ($case -ceq 'reparse')) { throw 'Wrong helper result.' }
            foreach ($path in $canary) {
                if ([IO.File]::GetAttributes($path) -ne ($original[$path] -bor $readOnly)) { throw 'Canary attributes changed.' }
            }
            if (!$refused) {
                $reason = $null
                try { [IO.Directory]::Delete($testRoot, $true) }
                catch { $reason = Get-ProofRootCleanupReason $_.Exception }
                if ($case -ceq 'unexpected_dir') {
                    if ($reason -cne 'io_generic' -or (Get-ProofRootCleanupResidual $testRoot) -cne 'proof.readonly_dir') {
                        throw 'Wrong residual directory result.'
                    }
                } elseif ($reason -cne 'access_denied') { throw 'Wrong read-only file result.' }
            }
            "ok prepare.shell_$case"
        } catch { throw "FAIL prepare.shell_$case" }
        finally {
            try {
                foreach ($path in $original.Keys) {
                    if (Test-Path -LiteralPath $path) { [IO.File]::SetAttributes($path, $original[$path]) }
                }
                if ($junction -and [IO.Directory]::Exists($junction)) { [IO.Directory]::Delete($junction) }
                if ([IO.Directory]::Exists($testRoot)) { [IO.Directory]::Delete($testRoot, $true) }
            } catch { throw 'FAIL prepare.shell_negative_teardown' }
        }
    }
    if ([IO.Directory]::GetFileSystemEntries($root).Length) { throw 'FAIL prepare.shell_empty_runner' }
    . (Join-Path $PSScriptRoot 'hex_prepare_entry_tools.ps1')
    $inputs = [IO.Directory]::CreateDirectory((Join-Path $root 'inputs')).FullName
    $probe = Join-Path $tools 'verify-stage.ps1'
    [IO.File]::WriteAllText($probe, @'
param($Helper, $StageRoot)
$ErrorActionPreference = 'Stop'
. $Helper
if ($env:GITHUB_ACTIONS -or $env:PIP_CONFIG_FILE -cne 'nul' -or
    $env:APPDATA -ine (Join-Path $HOME 'AppData\Roaming') -or $env:LOCALAPPDATA -ine (Join-Path $HOME 'AppData\Local') -or
    (Get-HexStageRoot $StageRoot) -ine $StageRoot) { exit 1 }
[Console]::Write('captured')
'@)
    $helper = Join-Path $PSScriptRoot 'qualify_hex_artifacts_internal.ps1'
    $arguments = '-NoProfile', '-NonInteractive', '-File', $probe, $helper, $inputs
    $reply = Invoke-HexPreparationTool (Join-Path $PSHOME 'pwsh.exe') $arguments $root 15000
    if ($reply -cne 'captured') { throw 'FAIL prepare.entry.bounded_child' }
    'ok prepare.entry.bounded_child'
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    throw
} finally {
    $objects = Join-Path $checkout '.git\objects'
    if ([IO.Directory]::Exists($objects)) {
        Get-ChildItem -LiteralPath $objects -File -Force -Recurse | Where-Object IsReadOnly | ForEach-Object { $_.IsReadOnly = $false }
    }
    [IO.Directory]::Delete($suite, $true)
}
'ok qualification.prepare.trusted_acquisition'
'ok qualification.prepare.sanitized_evidence'
'ok qualification.prepare.loader_boundary'
'ok qualification.prepare.checkout_worker'
'ok qualification.prepare.composed_acquisition'
'ok qualification.prepare.composed_projection'
'ok qualification.prepare.entry'
