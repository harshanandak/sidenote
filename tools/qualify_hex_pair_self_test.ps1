param([string]$Scenario, [string]$FixtureRoot, [switch]$Preparation)
$ErrorActionPreference = 'Stop'
$cases = [ordered]@{
    success = ''; input_mismatch = 'stage'; copy_missing = 'stage'; admit_missing = 'admit'; evidence_missing = 'evidence'
    install_exit = 'install'; install_stray = 'install'; exe_tampered = 'verify-install'; console_tampered = 'verify-install'
    binaries_swapped = 'verify-install'; pointer_missing = 'verify-install'; pointer_crlf = 'verify-install'
    pointer_no_lf = 'verify-install'; pointer_other = 'verify-install'; extra_file = 'verify-install'
    ready_timeout = 'ready'; late_ready = 'ready'; status_pid = 'ready'; status_oversize = 'ready'; malformed_preparing = 'ready'
    quit_reply = 'quit'; resident_exit = 'quit'; stray_after_quit = 'quit'; not_stopped = 'stopped'
    full_listener_off = 'ready'; full_listener_off_relaunch = 'relaunch'
    capture_recovers = ''; capture_expires = 'ready'; capture_relaunch_expires = 'relaunch'
    relaunch_pid = 'relaunch'; probe_failed = 'probe'; probe_exit = 'probe'
}
$prepareCases = [ordered]@{
    success = ''; invalid_provenance = 'input'; stale_source = 'input'; input_mismatch = 'input'; copy_missing = 'input'
    audio_mismatch = 'input'; evidence_missing = 'evidence'; evidence_changed = 'evidence'; install_exit = 'install'; install_stray = 'install'
    binaries_swapped = 'verify-install'; exe_digest = 'verify-install'; console_digest = 'verify-install'
    pointer_crlf = 'verify-install'; status_pid = 'ready.reply (field=pid; last=unknown)'; relaunch_pid = 'relaunch'
    stop_failure = 'ready.reply (field=pid; last=unknown)'
    quit_reply = 'quit'; not_stopped = 'stopped'
    settings_stray = 'start'
}
foreach ($stage in 'stop', 'processes', 'files', 'job') { $prepareCases["cleanup_$stage"] = "cleanup.$stage" }
$prepareCases.cleanup_first_failure = 'cleanup.stop'
$seedCases = [ordered]@{
    seed_success = ''; seed_full_refused = 'input'; seed_bad_image = 'verify-install'
    seed_reparse = 'stage'; seed_collision = 'stage'; seed_changed = 'stage'; seed_short = 'stage'
    seed_settings_bad = 'start'; seed_wrong_model = 'ready.reply (field=model.id; last=unknown)'; seed_wrong_relaunch = 'relaunch'
    seed_settings_stray = 'start'; seed_settings_bom = 'start'
    seed_settings_exists = 'start'; seed_settings_tamper = 'start'
    seed_bytes_preparing = 'ready.expired (last=preparing)'
    seed_bytes_exact = 'ready.expired (last=preparing)'
}
$ps = Join-Path $PSHOME 'pwsh.exe'
$wrapper = Join-Path $PSScriptRoot 'qualify_hex_pair.ps1'
function Assert($condition, $label) { if (!$condition) { throw "FAIL pair.$Scenario ($label)" } }
function Assert-PreparationListenerOff($Result) {
    Assert ($Result.capture_exercised -is [bool] -and !$Result.capture_exercised) 'capture was not exercised'
    foreach ($snapshot in $Result.before, $Result.after) {
        Assert ($snapshot.listener_running -is [bool] -and !$snapshot.listener_running) 'validated listener-off snapshot'
    }
}
if (!$Scenario) {
    $FixtureRoot = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ('hex-proof-path-canary-' + [guid]::NewGuid()))).FullName
    . (Join-Path $PSScriptRoot 'hex_qualification_fixture_helpers.ps1')
    try {
        New-HexProofFixtureBinary (Join-Path $FixtureRoot 'fake.exe')
        foreach ($mode in $cases.Keys) {
            & $ps -NoProfile -File $PSCommandPath -Scenario $mode -FixtureRoot $FixtureRoot
            if ($LASTEXITCODE) { throw "FAIL pair.$mode (child exit=$LASTEXITCODE)" }
        }
        foreach ($mode in (@($prepareCases.Keys) + @($seedCases.Keys))) {
            & $ps -NoProfile -File $PSCommandPath -Scenario $mode -FixtureRoot $FixtureRoot -Preparation
            if ($LASTEXITCODE) { throw "FAIL qualification.prepare.$mode (child exit=$LASTEXITCODE)" }
        }
        'ok qualification.prepare.frozen_inputs'
        'ok qualification.prepare'
        'ok pair.fixed_messages'
    } finally { [IO.Directory]::Delete($FixtureRoot, $true) }
    return
}

if ($Preparation) { . (Join-Path $PSScriptRoot 'qualify_hex_prepare_internal.ps1') }
else { . (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1') }
$fixtureName = if ($Preparation) { "prepare-$Scenario" } else { $Scenario }
$root = [IO.Directory]::CreateDirectory((Join-Path $FixtureRoot $fixtureName)).FullName
$root = [HexProofRunner]::CanonicalDirectory($root)
$fakeScenario = if ($Scenario -ceq 'stop_failure') { 'status_pid' } else { $Scenario }
$null = [IO.File]::WriteAllText((Join-Path $root 'fake-scenario.json'), (ConvertTo-Json $fakeScenario -Compress))
$fake = Join-Path $FixtureRoot 'fake.exe'
$bytes = [IO.File]::ReadAllBytes($fake)
$paths = @{ Evidence = Join-Path $root 'evidence.json'; Installer = Join-Path $root 'installer.exe'; Sidenote = $fake; Audio = $fake; Probe = $fake }
[IO.File]::WriteAllBytes($paths.Installer, $bytes)
$sourceExe = Join-Path $root 'hex.exe'
$sourceConsole = Join-Path $root 'hex.com'
[IO.File]::WriteAllBytes($sourceExe, [byte[]]($bytes + 1))
[IO.File]::WriteAllBytes($sourceConsole, [byte[]]($bytes + 2))
function Digest($path) {
    $file = [IO.File]::OpenRead($path)
    try { [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($file)).ToLowerInvariant() }
    finally { $file.Dispose() }
}
$candidate = Get-HexCandidate 'dev-1782'
$target = 'windows_x86_64'
$manifest = $candidate.manifest
$pin = $manifest[$target]
$pin.installer = @{ bytes = $bytes.Length; sha256 = Digest $paths.Installer }
$pin.exe = @{ bytes = $bytes.Length + 1; sha256 = Digest $sourceExe }
$pin.console = @{ bytes = $bytes.Length + 1; sha256 = Digest $sourceConsole }
$hashes = @{ Sidenote = Digest $paths.Sidenote; Audio = Digest $paths.Audio; Probe = Digest $paths.Probe }
$evidence = [ordered]@{ version = $manifest.version; source_commit = $manifest.source_commit; protocol = 6; publish_run = $candidate.publish_run
    artifacts = @(Get-HexArtifacts $manifest | ForEach-Object {
        @{ target = $_.target; kind = $_.kind; url = $_.url; bytes = $_.bytes; sha256 = $_.sha256
            signature = @{ status = 'Valid'; signer = $manifest.signer; timestamped = $true } }
    }) }
if ($Preparation -and $Scenario -ceq 'evidence_changed') { $evidence.artifacts[0].signature.timestamped = $false }
if ($Scenario -cne 'evidence_missing') { [IO.File]::WriteAllText($paths.Evidence, ($evidence | ConvertTo-Json -Depth 8)) }
if ($Scenario -ceq 'input_mismatch') { $bytes[0] = 0; [IO.File]::WriteAllBytes($paths.Installer, $bytes) }
if ($Scenario -ceq 'copy_missing') { [IO.File]::Delete($paths.Installer) }
$workRoot = if ($Scenario -ceq 'admit_missing') { Join-Path $root 'missing' } else { $root }
$trace = [Collections.Generic.List[string]]::new()
$results = [Collections.Generic.List[object]]::new()
$limits = @{ Overall = 30000; Install = 3000; Ready = 3000; Command = 10000; Quit = 3000; Probe = 6000 }
$prepareSource = 'a' * 40
$fixtureResidentPids = [Collections.Generic.List[int]]::new()
$fixtureInstallDrain = @{}
$seeded = $seedCases.Contains($Scenario)
$settingsCommand = @{ Calls = 0 }
$seedGuard = @{}
$patchFault = @{}
function Invoke-SeedFixture {
    $sourceSeed = Join-Path $root 'source-model.gguf'
    [IO.File]::WriteAllText($sourceSeed, 'pinned model')
    $fixtureSeedPin = Get-HexQualificationModelPin
    $fixtureSeedPin.bytes = [IO.FileInfo]::new($sourceSeed).Length
    $fixtureSeedPin.sha256 = Digest $sourceSeed
    function Get-HexQualificationModelPin { $fixtureSeedPin }
    if ($Scenario -ceq 'seed_changed') { [IO.File]::WriteAllText($sourceSeed, 'changed seed') }
    if ($Scenario -ceq 'seed_short') {
        [IO.File]::WriteAllText($sourceSeed, 'short')
        $fixtureSeedPin.sha256 = Digest $sourceSeed
    }
    $seedLink = Join-Path $root 'linked-model.gguf'
    $seedInput = $sourceSeed
    if ($Scenario -ceq 'seed_reparse') {
        $null = New-Item -ItemType SymbolicLink -Path $seedLink -Target $sourceSeed
        $seedInput = $seedLink
    }
    if ($Scenario -ceq 'seed_settings_exists') {
        $openSeedWorkspace = ${function:Open-ProofWorkspace}
        function Open-ProofWorkspace([string]$WorkRoot, [string]$Leaf) {
            $seedWorkspace = & $openSeedWorkspace @PSBoundParameters
            [IO.File]::WriteAllText((Join-Path $seedWorkspace.Inputs 'model-selection.json'), 'existing patch')
            $seedWorkspace
        }
    }
    if ($Scenario -cin 'seed_settings_bom', 'seed_settings_tamper') {
        $openProofFile = ${function:Open-ProofFile}
        function Open-ProofFile($Work, [string]$Path, [long]$Cap, [string]$Expected, [switch]$ExactSize) {
            if ([IO.Path]::GetFileName($Path) -ceq 'model-selection.json') {
                $bytes = [IO.File]::ReadAllBytes($Path)
                if ($Scenario -ceq 'seed_settings_bom') {
                    $bytes = [byte[]](@(0xef, 0xbb, 0xbf) + $bytes)
                    [IO.File]::WriteAllBytes($Path, $bytes)
                    $PSBoundParameters.Cap = $bytes.Length
                    $PSBoundParameters.Expected = Digest $Path
                } else {
                    $patchFault.OriginalMatched = $bytes.Length -eq $Cap -and (Digest $Path) -ieq $Expected
                    $bytes[0] = $bytes[0] -bxor 1
                    [IO.File]::WriteAllBytes($Path, $bytes)
                    $patchFault.Applied = [IO.FileInfo]::new($Path).Length -eq $Cap -and (Digest $Path) -ine $Expected
                }
            }
            & $openProofFile @PSBoundParameters
        }
    }
    if ($Scenario -ceq 'seed_success') {
        $closeWorkspace = ${function:Close-ProofWorkspace}
        function Close-ProofWorkspace($Work) {
            $seed = [IO.Path]::Combine($Work.Install, 'models', $fixtureSeedPin.filename)
            try { [IO.File]::Open($seed, 'Open', 'Write', 'ReadWrite,Delete').Dispose() }
            catch [IO.IOException] { $seedGuard.AtClose = ($_.Exception.GetBaseException().HResult -band 0xffff) -eq 32 }
            finally { & $closeWorkspace $Work }
        }
    }
    try {
        $seedOptions = @{ ModelSeedPath = $seedInput; Preparation = $Scenario -cne 'seed_full_refused' }
        Invoke-HexPairQualification $workRoot $paths $null $candidate $target $limits $trace 'work' @seedOptions
    } finally {
        if ($Scenario -ceq 'seed_reparse') { [IO.File]::Delete($seedLink) }
    }
}
function Invoke-PreparationFixture {
    $stage = [IO.Directory]::CreateDirectory((Join-Path $root 'preparation-inputs')).FullName
    if ([IO.File]::Exists($paths.Installer)) { [IO.File]::Copy($paths.Installer, (Join-Path $stage 'HexSetup.exe')) }
    if ([IO.File]::Exists($paths.Evidence)) { [IO.File]::Copy($paths.Evidence, (Join-Path $stage 'evidence.json')) }
    $speech = [Text.Encoding]::UTF8.GetBytes('public speech fixture')
    $wave = Join-Path $stage 'public-audio.wav'
    [IO.File]::WriteAllBytes($wave, $speech)
    $fixturePins = Get-HexQualificationPins
    $fixturePins.hex_files['HexSetup.exe'] = $pin.installer
    $fixturePins.public_speech.bytes = $speech.Length
    $fixturePins.public_speech.sha256 = Digest $wave
    $frozenFixturePins = $fixturePins | ConvertTo-Json -Depth 8
    $fixturePins.mode = 'prepare'
    $fixturePins.sidenote = @{ source_commit = $prepareSource }
    switch ($Scenario) {
        invalid_provenance { $fixturePins.public_speech.Remove('license') }
        stale_source { $fixturePins.sidenote.source_commit = 'b' * 40 }
        audio_mismatch { [IO.File]::WriteAllText($wave, 'public speech altered') }
    }
    $fixturePrepareCandidate = $candidate
    function Get-HexCandidate([string]$Version) {
        if ($Version -cne 'dev-1782') { throw 'Unexpected preparation candidate.' }
        $fixturePrepareCandidate
    }
    function Get-HexQualificationPins { $frozenFixturePins | ConvertFrom-Json -AsHashtable }
    if ($Scenario -ceq 'relaunch_pid') {
        $nativePidRead = ${function:Get-HexPairResidentPid}
        function Get-HexPairResidentPid($Resident) {
            $fixtureResidentPids.Add((& $nativePidRead $Resident))
            $fixtureResidentPids[0]
        }
    }
    if ($Scenario -ceq 'install_stray') {
        $readInstallDeadline = ${function:Get-HexPairInstallDeadline}
        $drainInstallerJob = ${function:Assert-HexPairEmpty}
        function Get-HexPairInstallDeadline($Runner, [int]$Budget) {
            $fixtureInstallDrain.Budget = $Budget
            $fixtureInstallDrain.Expected = & $readInstallDeadline $Runner $Budget
            $fixtureInstallDrain.Expected
        }
        function Assert-HexPairEmpty($Runner, [long]$Until) {
            $fixtureInstallDrain.Actual = $Until
            & $drainInstallerJob $Runner $Until
        }
    }
    Invoke-HexInstallerPreparation $workRoot $stage ($fixturePins | ConvertTo-Json -Depth 8) $prepareSource $limits $trace 'work'
}
$quitTrace = @{ Exit = 'unknown' }
$invokeFixtureCommand = ${function:Invoke-ProofCommand}
function Invoke-ProofCommand($Runner, $Image, [string[]]$Argv, $Directory, $Environment, [int]$Limit, [string]$Step,
    [long]$Until = $Runner.Overall) {
    if ($Argv[0] -ceq 'settings') {
        $settingsCommand.Calls++
        $settingsCommand.Bounded = $Limit -eq $limits.Command -and $Until -eq $Runner.Overall
        $settingsCommand.Stopped = $Runner.Active -eq 0
        $settingsReply = & $invokeFixtureCommand @PSBoundParameters
        $settingsCommand.Exit = $settingsReply.Exit
        $settingsCommand.ActiveAfterApply = $Runner.Active
        return $settingsReply
    }
    if ($Step -cne 'quit') { return & $invokeFixtureCommand @PSBoundParameters }
    $quitTrace.Until = $Until
    $quitTrace.Exit = 'unknown'
    $quitReply = & $invokeFixtureCommand @PSBoundParameters
    if ($quitReply.Exit -is [uint32]) { $quitTrace.Exit = $quitReply.Exit }
    $quitReply
}
$stopWitness = @{}
$stopFixtureJob = ${function:Stop-HexPairJob}
function Stop-HexPairJob($Runner) {
    if ($Scenario -ceq 'capture_relaunch_expires') {
        $stopWitness.Expired = $step -ceq 'relaunch' -and $readyDiagnostic.predicate -ceq 'expired' -and
            $readyDiagnostic.state -ceq 'capture-unknown'
    }
    if ($step -ceq 'quit') {
        # Sample the resident before final job cleanup can terminate it.
        if ($quitTrace.Until -ne $until) { $quitTrace.Exit = 'unknown' }
        $quitTrace.Expired = $Runner.Clock.ElapsedMilliseconds -ge $until
        try {
            $quitTrace.Resident = if ([HexProofRunner]::Wait($resident, 0)) { [HexProofRunner]::ExitCode($resident) } else { 'running' }
        } catch { $quitTrace.Resident = 'unknown' }
    }
    if ($Scenario -cne 'stop_failure') { return & $stopFixtureJob $Runner }
    $stopWitness.job = $Runner.Job
    # Drain the synthetic processes before injecting the stop failure.
    $Runner.Stop()
    $Runner.Trace.Add('stop-threw')
    throw 'Synthetic stop failure.'
}
$cleanupFaults = if ($Scenario -ceq 'cleanup_first_failure') { 'stop', 'files' }
    elseif ($Scenario -clike 'cleanup_*') { $Scenario.Substring('cleanup_'.Length) }
$cleanupWitness = @{ Attempts = [Collections.Generic.List[string]]::new() }
if ($cleanupFaults) {
    $invokeFixtureCleanup = ${function:Invoke-HexPairCleanup}
    function Invoke-HexPairCleanup($Cleanup, $Stage, [scriptblock]$Action) {
        $cleanupWitness.Attempts.Add($Stage)
        $cleanupWitness.Job = $runner.Job
        if ($Stage -cin $cleanupFaults) {
            $releaseFixtureStage = $Action
            $Action = { & $releaseFixtureStage; throw 'hex-proof-path-canary' }
        }
        & $invokeFixtureCleanup $Cleanup $Stage $Action
    }
}
$failure = ''
try {
    & {
        if ($seeded) { Invoke-SeedFixture }
        elseif ($Preparation) { Invoke-PreparationFixture }
        else { Invoke-HexPairQualification $workRoot $paths $hashes $candidate $target $limits $trace 'work' }
    } | ForEach-Object { $results.Add($_) }
}
catch { $failure = $_.Exception.Message }
$finished = [DateTime]::UtcNow.Ticks
function Get-PairFixtureFailure([string]$Message) {
    $steps = 'input|admit|stage|evidence|install|verify-install|start|ready|quit|stopped|relaunch|probe|final|cleanup\.(?:stop|processes|files|job)'
    if ($Message -cmatch "\AHex pair qualification failed: ($steps)\.\z") { return $Matches[1] }
    if ($Message) { 'unrecognized' } else { 'none' }
}
$fixedFailure = Get-PairFixtureFailure $failure
$failureLabel = "failure=$fixedFailure, output count=$($results.Count)"
if ($quitTrace.ContainsKey('Expired')) {
    $failureLabel += ", quit exit=$($quitTrace.Exit), resident exit=$($quitTrace.Resident), quit expired=$($quitTrace.Expired)"
}
$work = Join-Path $root 'work'
$run = Join-Path $work 'run'
$calls = @(if ([IO.File]::Exists((Join-Path $run 'calls.jsonl'))) {
    [IO.File]::ReadLines((Join-Path $run 'calls.jsonl')) | ForEach-Object { ConvertFrom-Json -AsHashtable $_ }
})
$step = if ($seeded) { $seedCases[$Scenario] } elseif ($Preparation) { $prepareCases[$Scenario] } else { $cases[$Scenario] }
function Assert-SettingsStrayRefused {
    Assert ($settingsCommand.Calls -eq 1 -and $settingsCommand.Bounded -and $settingsCommand.Stopped -and
        $settingsCommand.Exit -eq 0 -and $settingsCommand.ActiveAfterApply -gt 0 -and $calls.Count -eq 3 -and
        $calls[1].args[0] -ceq 'settings' -and $calls[2].args[0] -ceq 'settings') 'live child refused before resident launch'
    Assert (($trace -join ',') -ceq 'terminate,empty,close-process,release-files,close-job') 'stray settings child was drained'
}
if ($seeded) {
    $models = Join-Path $work 'profile\roaming\hex\models'
    $copiedSeed = Join-Path $models 'parakeet-unified-en-0.6b-Q8_0.gguf'
    $settingsCalls = @($calls | Where-Object { $_.args[0] -ceq 'settings' })
    if ($Scenario -cin 'seed_success', 'seed_settings_bad', 'seed_wrong_model', 'seed_wrong_relaunch',
        'seed_bytes_preparing', 'seed_bytes_exact', 'seed_settings_stray', 'seed_settings_bom') {
        Assert ($settingsCommand.Calls -eq 1 -and $settingsCommand.Bounded -and $settingsCommand.Stopped -and
            $settingsCalls.Count -eq 2) 'one bounded stopped settings apply'
        $console = Join-Path $work "profile\roaming\hex\versions\$($manifest.version)\hex.com"
        $patchPath = Join-Path $work 'inputs\model-selection.json'
        $expectedArgv = @('settings', 'apply', $patchPath, '--json') -join [char]0
        Assert ($calls[0].args[0] -ceq '/VERYSILENT' -and $calls[1].image -ceq $console -and
            ($calls[1].args -join [char]0) -ceq $expectedArgv) 'guarded console applied exact patch before first resident'
    }
    if ($step) {
        Assert ($failure -ceq "Hex pair qualification failed: $step." -and !$results.Count) "expected=$step, $failureLabel"
        switch -CaseSensitive ($Scenario) {
            seed_full_refused { Assert (!$calls.Count) 'full mode refused the seed before launch' }
            seed_bad_image { Assert ($calls.Count -eq 1 -and ![IO.Directory]::Exists($models)) 'image verification precedes seed staging' }
            seed_collision { Assert ($calls.Count -eq 1 -and [IO.File]::ReadAllText($copiedSeed) -ceq 'existing model') 'collision preserved' }
            seed_settings_bad { Assert ($calls.Count -eq 3) 'wrong settings protocol refused before launch' }
            seed_settings_stray { Assert-SettingsStrayRefused }
            { $_ -cin 'seed_settings_exists', 'seed_settings_tamper' } {
                Assert ($calls.Count -eq 1 -and $calls[0].args[0] -ceq '/VERYSILENT' -and $settingsCommand.Calls -eq 0) 'no settings or resident launch'
                if ($Scenario -ceq 'seed_settings_exists') {
                    Assert ([IO.File]::ReadAllText((Join-Path $work 'inputs\model-selection.json')) -ceq 'existing patch') 'existing patch kept'
                } else {
                    Assert ($patchFault.OriginalMatched -and $patchFault.Applied) 'same-length patch tamper presented to original digest guard'
                }
            }
            seed_settings_bom { Assert ($settingsCommand.Exit -eq 94 -and $calls.Count -eq 3) 'guarded BOM patch refused before launch' }
            seed_wrong_model { Assert ($calls.Count -eq 6) 'wrong first selection refused before quit' }
            seed_wrong_relaunch { Assert ($calls.Count -eq 13) 'wrong relaunch selection refused before second quit' }
            { $_ -cin 'seed_bytes_preparing', 'seed_bytes_exact' } {
                Assert ($calls.Count -gt 6 -and !$($calls | Where-Object { $_.args[0] -ceq 'quit' })) 'full byte count stayed preparing'
            }
            default { Assert ($calls.Count -eq 1 -and !$settingsCalls.Count) 'invalid seed refused before selection and app launch' }
        }
        if ($Scenario -cin 'seed_short', 'seed_changed') {
            Assert (![IO.File]::Exists($copiedSeed)) 'rejected seed left no leaf'
        }
        $witness = switch -CaseSensitive ($Scenario) {
            seed_reparse { 'reparse_refused' }
            seed_changed { 'changed_refused' }
            seed_wrong_model { 'wrong_model_refused' }
            seed_wrong_relaunch { 'relaunch_selection' }
            seed_bytes_preparing { 'bytes_not_network_proof' }
        }
        if ($witness) { "ok seed.$witness" }
    } else {
        Assert (!$failure -and $results.Count -eq 1) "expected one seeded preparation result, $failureLabel"
        $seedResult = $results[0]
        Assert-PreparationListenerOff $seedResult
        $seedJson = $seedResult | ConvertTo-Json -Depth 8
        Assert ($seedResult.seed_verified -ceq $true -and $seedResult.before.model_id -ceq 'parakeet_unified_en' -and
            $seedResult.after.model_id -ceq 'parakeet_unified_en' -and
            $seedJson -cnotmatch '"(?:downloaded_bytes|no_download|pid|probe)"|hex-proof-(path|output)-canary') 'seed proof reports only validated selection'
        foreach ($record in $seedResult, $seedResult.before, $seedResult.after) {
            Assert (!$record.Contains('downloaded_bytes')) 'positive counter did not enter evidence'
        }
        $residents = @($calls | Where-Object { $_.args[0] -ceq 'app' })
        Assert ($calls.Count -eq 17 -and $residents.Count -eq 2 -and $residents[0].pid -ne $residents[1].pid -and
            $seedResult.relaunch_new_pid -ceq $true) 'both seeded lifecycles ran with distinct native PIDs'
        Assert (@($calls | Where-Object { $_.args[0] -ceq 'quit' }).Count -eq 4 -and
            !($calls | Where-Object { [IO.Path]::GetFileName($_.image) -ceq 'public-probe.exe' })) 'seeded preparation quit twice without a probe'
        $onlySeed = [IO.Directory]::GetFileSystemEntries($models).Count -eq 1 -and [IO.File]::ReadAllText($copiedSeed) -ceq 'pinned model'
        Assert ([IO.File]::ReadAllText((Join-Path $run 'seed-guards')) -ceq '..' -and $onlySeed) 'guarded seed at exact destination'
        Assert ([IO.File]::Exists((Join-Path $run 'seed-final-quit-guard')) -and $seedGuard.AtClose) 'seed write denied through workspace close'
        [IO.File]::Open($copiedSeed, 'Open', 'Write', 'ReadWrite,Delete').Dispose()
        Assert (($trace -join ',') -ceq 'empty,close-process,release-files,close-job') 'seeded lifecycle cleaned up'
        'ok seed.guard_lifetime'
        'ok seed.destination'
        'ok seed.settings_apply_bounded'
        'ok seed.listener_off'
    }
    "ok seed.case.$Scenario"
    return
}
if ($step) {
    Assert ($failure -ceq "Hex pair qualification failed: $step." -and !$results.Count) "expected=$step, $failureLabel"
    if ($Scenario -ceq 'resident_exit') {
        Assert ($quitTrace.Exit -eq 0 -and $quitTrace.Resident -eq 1 -and $quitTrace.Expired -is [bool]) 'quit trace captured resident exit'
        Assert ($fixedFailure -ceq 'quit' -and (Get-PairFixtureFailure 'Hex pair qualification failed: probe.') -ceq 'probe') 'fixed step tokens'
        foreach ($reason in 'ready.status_command (0; code=transport)', 'ready.status_command (9999999999; code=transport)',
            'ready.expired (last=capture-unknown)') {
            Assert ((Get-PairFixtureFailure "Hex pair qualification failed: $reason.") -ceq 'unrecognized') 'diagnostic suffix refused'
        }
    }
    if ($step -cin 'input', 'admit', 'evidence', 'stage', 'verify-install') {
        Assert ($calls.Count -eq [int]($step -ceq 'verify-install')) "unexpected launch count=$($calls.Count)"
    }
    if ($Scenario -cin 'late_ready', 'status_oversize') {
        $limit = if ($Scenario -ceq 'late_ready') { 3900 } else { 2500 }
        $elapsed = ($finished - $calls[-1].ticks) / 10000
        Assert ($calls[-1].args[0] -ceq 'status' -and $elapsed -lt $limit) "status elapsed=$elapsed ms, limit=$limit"
    }
    if ($Scenario -ceq 'ready_timeout') { Assert ($calls.Count -gt 4) "valid preparation did not retry (calls=$($calls.Count))" }
    if ($Scenario -ceq 'malformed_preparing') { Assert ($calls.Count -eq 4) "malformed reply retried (calls=$($calls.Count))" }
    if ($Scenario -cin 'full_listener_off', 'full_listener_off_relaunch', 'capture_expires', 'capture_relaunch_expires') {
        Assert (!($calls | Where-Object { [IO.Path]::GetFileName($_.image) -ceq 'public-probe.exe' })) 'refused before the probe'
        if ($Scenario -ceq 'capture_relaunch_expires') {
            Assert ($stopWitness.Expired -and [IO.FileInfo]::new((Join-Path $run 'capture-polls')).Length -gt 1 -and
                @($calls | Where-Object { $_.args[0] -ceq 'app' }).Count -eq 2 -and
                @($calls | Where-Object { $_.args[0] -ceq 'quit' }).Count -eq 2) 'second launch alone expired with unknown capture'
            Assert (($trace -join ',') -clike 'terminate,empty,*,close-process,release-files,close-job') 'expired relaunch cleaned up'
        } elseif ($Scenario -ceq 'capture_expires') {
            Assert ([IO.FileInfo]::new((Join-Path $run 'capture-polls')).Length -gt 1 -and
                !($calls | Where-Object { $_.args[0] -ceq 'quit' })) 'unknown capture polled and expired before quit'
        } else {
            $launchCount = if ($Scenario -ceq 'full_listener_off') { 4 } else { 11 }
            Assert ($calls.Count -eq $launchCount -and $calls[-1].args[0] -ceq 'status') 'listener-off refused at the expected status'
        }
    }
    if ($Scenario -ceq 'install_stray') {
        $beat = Join-Path $run 'heartbeat'
        $length = [IO.FileInfo]::new($beat).Length
        Start-Sleep -Milliseconds 200
        Assert (($trace -join ',') -ceq 'terminate,empty,close-process,release-files,close-job' -and
            $length -gt 0 -and [IO.FileInfo]::new($beat).Length -eq $length) "cleanup trace=$($trace -join ','), heartbeat=$length"
        if ($Preparation) { 'ok qualification.prepare.cleanup' } else { 'ok pair.cleanup_order' }
    }
    if ($Preparation) {
        if ($cleanupFaults) {
            Assert (($cleanupWitness.Attempts -join ',') -ceq 'stop,processes,files,job' -and $cleanupWitness.Job.IsClosed -and
                ($trace -join ',') -ceq 'empty,close-process,release-files,close-job') 'all cleanup stages attempted in order'
        }
        if ($Scenario -ceq 'cleanup_files') {
            $fullTools = [IO.Directory]::CreateDirectory((Join-Path $root 'full-entry')).FullName
            $fullEntry = Join-Path $fullTools 'qualify_hex_pair.ps1'
            Copy-Item -LiteralPath $wrapper -Destination $fullEntry
            [IO.File]::WriteAllText((Join-Path $fullTools 'candidate.json'), ($candidate | ConvertTo-Json -Depth 8))
            [IO.File]::WriteAllText((Join-Path $fullTools 'qualify_hex_pair_internal.ps1'), @'
. (Join-Path $env:HEX_PAIR_CLEANUP_FIXTURE_TOOLS 'qualify_hex_pair_internal.ps1')
function Get-HexCandidate { [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'candidate.json')) | ConvertFrom-Json -AsHashtable }
$releaseFullWorkspace = ${function:Close-ProofWorkspace}
function Close-ProofWorkspace($Work) {
    & $releaseFullWorkspace $Work
    throw 'hex-proof-path-canary'
}
'@)
            $fullArgs = '-WorkRoot', $root, '-ArtifactEvidence', $paths.Evidence, '-Installer', $paths.Installer,
                '-Sidenote', $paths.Sidenote, '-PublicAudio', $paths.Audio, '-PublicProbe', $paths.Probe,
                '-SidenoteSha256', $hashes.Sidenote, '-PublicAudioSha256', $hashes.Audio, '-PublicProbeSha256', $hashes.Probe
            $previousTools = $env:HEX_PAIR_CLEANUP_FIXTURE_TOOLS
            try {
                $env:HEX_PAIR_CLEANUP_FIXTURE_TOOLS = $PSScriptRoot
                $fullLines = @(& $ps -NoProfile -File $fullEntry @fullArgs 2>&1)
                Assert ($LASTEXITCODE -eq 1 -and ($fullLines -join [char]10) -ceq 'Hex pair qualification failed: cleanup.files.') 'full cleanup forwarding'
            } finally { $env:HEX_PAIR_CLEANUP_FIXTURE_TOOLS = $previousTools }
            'ok pair.cleanup_full_entry'
        }
        if ($Scenario -ceq 'settings_stray') { Assert-SettingsStrayRefused }
        if ($Scenario -ceq 'stop_failure') {
            Assert ([IO.File]::ReadAllText((Join-Path $run 'guards')) -ceq '3') 'installed file guards were held'
            Assert ($stopWitness.job.IsClosed -and
                ($trace -join ',') -clike '*,stop-threw,close-process,release-files,close-job') 'cleanup after stop failure'
            Assert-ProofNamespace $work
            [IO.Directory]::Delete($work, $true)
            Assert (![IO.Directory]::Exists($work)) 'owned tree removed'
            'ok qualification.prepare.cleanup_prior_failure'
        }
        if ($Scenario -ceq 'relaunch_pid') {
            Assert ($fixtureResidentPids.Count -eq 2 -and $fixtureResidentPids[0] -gt 0 -and
                $fixtureResidentPids[1] -gt 0 -and $fixtureResidentPids[0] -ne $fixtureResidentPids[1]) 'two distinct native PID reads'
        }
        if ($Scenario -ceq 'install_stray') {
            Assert ($fixtureInstallDrain.Budget -eq $limits.Install -and $fixtureInstallDrain.Expected -gt 0 -and
                $fixtureInstallDrain.Actual -eq $fixtureInstallDrain.Expected) 'installer drain must use the install deadline'
        }
        if ($Scenario -cin 'exe_digest', 'console_digest') {
            Assert ($calls[0].args[0] -ceq '/VERYSILENT') 'only the installer should launch'
            $installed = Join-Path $work "profile\roaming\hex\versions\$($manifest.version)"
            foreach ($image in 'exe', 'console') {
                $name = if ($image -ceq 'exe') { 'hex.exe' } else { 'hex.com' }
                $path = Join-Path $installed $name
                $matches = (Digest $path) -ceq $pin[$image].sha256
                Assert ([IO.FileInfo]::new($path).Length -eq $pin[$image].bytes -and
                    $matches -eq ($Scenario -cne "${image}_digest")) "independent installed digest for $name"
            }
        }
        if ($step -ceq 'input') { "ok qualification.prepare.frozen_inputs.$Scenario" }
        else { "ok qualification.prepare.$Scenario" }
        return
    }
    "ok pair.$($Scenario -creplace '^pointer_(crlf|no_lf|other)$', 'pointer_bytes/$1')"
    return
}
Assert (!$failure -and $results.Count -eq 1) "expected one successful result, $failureLabel"
$install = Join-Path $work 'profile\roaming\hex'
$exe = Join-Path $install "versions\$($manifest.version)\hex.exe"
$console = Join-Path $install "versions\$($manifest.version)\hex.com"
$images = @{ i = Join-Path $work 'inputs\HexSetup.exe'; x = $exe; c = $console; p = Join-Path $work 'inputs\public-probe.exe' }
$steps = 'i/install', 'x/app', 'c/status', 'x/status', 'c/quit', 'x/quit', 'c/status', 'x/status', 'x/app',
    'c/status', 'x/status', 'p/probe', 'c/quit', 'x/quit', 'c/status', 'x/status'
if ($Preparation) {
    $steps = @($steps[0], 'c/settings', 'x/settings') + @($steps[1..($steps.Count - 1)] | Where-Object { $_ -cne 'p/probe' })
} elseif ($Scenario -ceq 'capture_recovers') {
    $steps = @($steps[0..1]) + @('c/status', 'x/status', 'c/status', 'x/status') + @($steps[2..($steps.Count - 1)])
}
Assert ($calls.Count -eq $steps.Count) "launch count=$($calls.Count), expected=$($steps.Count)"
for ($i = 0; $i -lt $steps.Count; $i++) {
    $key, $verb = $steps[$i].Split('/')
    $argv = switch ($verb) {
        install { '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER', "/DIR=$install", "/LOG=$(Join-Path $work 'logs\setup.log')" }
        app { 'app', '--hidden' }
        settings { 'settings', 'apply', (Join-Path $work 'inputs\model-selection.json'), '--json' }
        probe { (Join-Path $work 'inputs\sidenote.exe'), $console, (Join-Path $work 'inputs\public-audio.wav') }
        default { $verb, '--json' }
    }
    Assert ($calls[$i].image -ceq $images[$key] -and $calls[$i].directory -ceq $run -and $calls[$i].updates -ceq '1' -and
        $calls[$i].profile -ceq (Join-Path $work 'profile') -and ($calls[$i].args -join [char]0) -ceq ($argv -join [char]0)) "launch $i ($verb, argc=$($calls[$i].args.Count))"
}
$json = $results[0] | ConvertTo-Json -Depth 8
$residents = @($calls | Where-Object { $_.args[0] -ceq 'app' })
if ($Preparation) {
    $result = $results[0]
    $keys = 'mode,status,target,capture_exercised,version,source_commit,publish_run,artifacts,before,after,' +
        'relaunch_new_pid,sidenote_source_commit,public_audio_sha256'
    Assert (($result.Keys -join ',') -ceq $keys -and $result.mode -ceq 'prepare' -and $result.status -ceq 'prepared' -and
        $result.sidenote_source_commit -ceq $prepareSource -and $result.target -ceq $target -and
        $result.before.app_version -ceq $manifest.version -and $result.after.app_version -ceq $manifest.version -and
        $result.public_audio_sha256 -ceq (Digest (Join-Path $root 'preparation-inputs\public-audio.wav')) -and
        $json -cnotmatch 'hex-proof-(path|output)-canary|"pid"|"probe"') 'sanitized preparation projection'
    Assert ($residents.Count -eq 2 -and $residents[0].pid -ne $residents[1].pid -and $result.relaunch_new_pid -ceq $true) 'distinct relaunch'
    Assert-PreparationListenerOff $result
    Assert ($settingsCommand.Calls -eq 1 -and $settingsCommand.Bounded -and $settingsCommand.Stopped -and
        $settingsCommand.Exit -eq 0 -and $settingsCommand.ActiveAfterApply -eq 0) 'bounded seedless settings completed before launch'
    Assert (($trace -join ',') -ceq 'empty,close-process,release-files,close-job') 'seedless lifecycle cleaned up'
    Assert (([IO.File]::ReadAllText((Join-Path $run 'guards'))) -ceq '3') 'installed images and pointer guarded'
    foreach ($name in 'sidenote.exe', 'public-audio.wav', 'public-probe.exe') {
        Assert (!(Test-Path -LiteralPath (Join-Path $work "inputs\$name"))) 'preparation must stage only the installer'
    }
    $fullFailure = ''
    try { $null = Read-HexProbeReply $json 0 } catch { $fullFailure = $_.Exception.Message }
    Assert ($fullFailure -ceq 'Unexpected or duplicate property in manifest: probe') 'full probe must reject preparation evidence'
    'ok qualification.prepare.install'
    'ok qualification.prepare.lifecycle'
    'ok qualification.prepare.evidence'
    'ok qualification.prepare.listener_off'
    return
}
Assert ($residents.Count -eq 2 -and $residents[0].pid -ne $residents[1].pid -and $results[0].relaunch_new_pid -ceq $true -and
    ($results[0].Keys -join ',') -ceq 'target,version,source_commit,publish_run,artifacts,before,after,relaunch_new_pid,probe' -and
    $json -cnotmatch 'hex-proof-path-canary|"pid"') "projection keys=$($results[0].Count), residents=$($residents.Count)"
Assert (([IO.File]::ReadAllText((Join-Path $run 'guards'))) -ceq '3') 'resident writes must be refused by all three guards'
if ($Scenario -ceq 'capture_recovers') {
    Assert ([IO.FileInfo]::new((Join-Path $run 'capture-polls')).Length -eq 4) 'unknown capture recovered before the full probe'
    'ok pair.capture_recovers'
    return
}
$writer = [IO.File]::Open($console, 'Open', 'Write', 'ReadWrite, Delete')
$writer.Dispose()
'ok pair.guards_hold'
'ok pair.success'
$inputs = '-WorkRoot', $root, '-ArtifactEvidence', $paths.Evidence, '-Installer', $paths.Installer,
    '-Sidenote', $paths.Sidenote, '-PublicAudio', $paths.Audio, '-PublicProbe', $paths.Probe,
    '-SidenoteSha256', $hashes.Sidenote, '-PublicAudioSha256', $hashes.Audio, '-PublicProbeSha256', $hashes.Probe
$runnerKind = $env:RUNNER_ENVIRONMENT
try {
    foreach ($mode in 'dot', 'missing', 'version', 'self-hosted') {
        $command = switch ($mode) {
            dot { '-Command', ". '$($wrapper.Replace("'", "''"))'" }
            missing { '-File', $wrapper }
            version { ('-File', $wrapper, '-Candidate', 'unapproved') + $inputs }
            default { $env:RUNNER_ENVIRONMENT = 'self-hosted'; ('-File', $wrapper) + $inputs }
        }
        $result = @(& $ps -NoProfile @command 2>&1)
        Assert ($LASTEXITCODE -eq 1 -and ($result -join [char]10) -ceq 'Hex pair qualification failed: input.') "wrapper refusal $mode (exit=$LASTEXITCODE, lines=$($result.Count))"
    }
} finally { $env:RUNNER_ENVIRONMENT = $runnerKind }
'ok pair.wrapper_refusals'
foreach ($file in 'qualify_hex_pair_internal.ps1', 'hex_proof_workspace.ps1') {
    $ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $file), [ref]$null, [ref]$null)
    $hashing = if ($file -clike '*workspace*') {
        $ast.FindAll({ param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -cin 'Copy-ProofInput', 'Open-ProofFile' }, $true)
    } else { $ast }
    foreach ($scope in $hashing) {
        $bad = $scope.Find({ param($node) $node -is [Management.Automation.Language.CommandAst] -and
            $node.GetCommandName() -in 'Get-FileHash', 'Get-Item', 'Get-Content', 'Resolve-Path', 'Join-Path' }, $true)
        Assert (!$bad) "integrity cmdlet in $file"
    }
}
'ok pair.no_cmdlets'
