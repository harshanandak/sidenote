. ([IO.Path]::Combine($PSScriptRoot, 'hex_proof_workspace.ps1'))
. ([IO.Path]::Combine($PSScriptRoot, 'hex_proof_json.ps1'))

function Assert-HexPairEmpty($Runner, [long]$Until) {
    while ($Runner.Active -and $Runner.Remaining($Until)) {
        Start-Sleep -Milliseconds ([Math]::Min(50, $Runner.Remaining($Until)))
    }
    if (!$Runner.Remaining($Until) -or $Runner.Active) { throw 'Proof job did not exit naturally.' }
}

function Assert-HexPairFolder([string]$Folder) {
    $entries = [IO.Directory]::GetFileSystemEntries($Folder) | ForEach-Object { [IO.Path]::GetFileName($_) } | Sort-Object
    if (($entries -join ',') -cne 'hex.com,hex.exe') { throw 'Unexpected version folder contents.' }
}

function Get-HexPairResidentPid($Resident) {
    [HexProofRunner]::GetProcessId($Resident)
}

function Get-HexPairInstallDeadline($Runner, [int]$Budget) {
    $Runner.Deadline($Budget)
}

function Stop-HexPairJob($Runner) {
    $Runner.Stop()
}

function Invoke-HexPairCleanup([hashtable]$Cleanup, [string]$Stage, [scriptblock]$Action) {
    try { & $Action }
    catch {
        if (!$Cleanup.Stage) { $Cleanup.Stage = $Stage }
        throw
    }
}

function Invoke-HexPairQualification($WorkRoot, $Paths, $Hashes, $Candidate, $Target, $Limits,
    [Collections.Generic.List[string]]$Trace, [string]$Leaf = [guid]::NewGuid().ToString('N'), [switch]$Preparation, [string]$ModelSeedPath,
    [hashtable]$WorkspaceAcquisition) {
    if ($ModelSeedPath -and !$Preparation) { Throw-ProofFailure 'input' }
    $step = 'admit'
    $runner = $work = $failure = $null
    $seedModelId = $null
    try {
        $runner = [HexProofRunner]::new($Limits.Overall)
        $work = Open-ProofWorkspace $WorkRoot $Leaf $WorkspaceAcquisition
        $step = 'evidence'
        $evidence = Assert-HexPairEvidence $Paths.Evidence $Candidate
        $pin = $Candidate.manifest[$Target]
        $step = 'stage'
        $installer = Copy-ProofInput $work $Paths.Installer 'HexSetup.exe' $pin.installer.bytes $pin.installer.sha256
        if (!$Preparation) {
            $sidenote = Copy-ProofInput $work $Paths.Sidenote 'sidenote.exe' 512MB $Hashes.Sidenote
            $audio = Copy-ProofInput $work $Paths.Audio 'public-audio.wav' 512MB $Hashes.Audio
            $probe = Copy-ProofInput $work $Paths.Probe 'public-probe.exe' 512MB $Hashes.Probe
        }
        $step = 'install'
        $until = Get-HexPairInstallDeadline $runner $Limits.Install
        $launch = Get-ProofLaunch $work $installer
        $setup = Start-ProofProcess $runner @launch -Argv @(Get-ProofInstallerArgs $work) -Until $until
        if ((Wait-ProofProcess $runner $setup $until) -ne 0) { throw 'Installer failed.' }
        Assert-HexPairEmpty $runner $until
        $step = 'verify-install'
        Assert-ProofNamespace $work.Root
        $versionFolder = [IO.Path]::Combine($work.Install, 'versions', $evidence.version)
        Assert-HexPairFolder $versionFolder
        $pointer = [IO.Path]::Combine($work.Install, 'current-version')
        $pointerBytes = [Text.Encoding]::UTF8.GetBytes($evidence.version + [char]10)
        $pointerHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($pointerBytes))
        $null = Open-ProofFile $work $pointer $pointerBytes.Length $pointerHash
        $exe = Open-ProofFile $work ([IO.Path]::Combine($versionFolder, 'hex.exe')) $pin.exe.bytes $pin.exe.sha256
        $console = Open-ProofFile $work ([IO.Path]::Combine($versionFolder, 'hex.com')) $pin.console.bytes $pin.console.sha256

        if ($ModelSeedPath) {
            $step = 'stage'
            $modelPin = Get-HexQualificationModelPin
            Assert-ProofPathSyntax $ModelSeedPath
            $null = Resolve-ProofWorkRoot ([IO.Path]::GetDirectoryName($ModelSeedPath))
            Assert-ProofChain $ModelSeedPath
            Assert-ProofChain $work.Install
            $models = [IO.Path]::Combine($work.Install, 'models')
            [HexProofRunner]::CreateWorkspace($models)
            $null = Copy-ProofInput $work $ModelSeedPath $modelPin.filename $modelPin.bytes $modelPin.sha256 -Destination $models -ExactSize
            Assert-ProofNamespace $work.Root
            $seedModelId = $modelPin.id
        }
        if ($Preparation) {
            $step = 'start'
            $patch = [IO.Path]::Combine($work.Inputs, 'model-selection.json')
            $settings = [ordered]@{}
            if ($ModelSeedPath) {
                $settings['transcription.model'] = $seedModelId
                $settings['transcription.language'] = 'en'
            }
            $settings.enable_on_launch = $false
            $patchBytes = [Text.Encoding]::UTF8.GetBytes(($settings | ConvertTo-Json -Compress))
            $patchFile = [IO.File]::Open($patch, 'CreateNew', 'Write', 'None')
            try { $patchFile.Write($patchBytes, 0, $patchBytes.Length) } finally { $patchFile.Dispose() }
            $patchHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($patchBytes))
            $null = Open-ProofFile $work $patch $patchBytes.Length $patchHash -ExactSize
            $launch = Get-ProofLaunch $work $console
            $settingsArgs = 'settings', 'apply', $patch, '--json'
            $reply = Invoke-ProofCommand $runner @launch -Argv $settingsArgs -Limit $Limits.Command -Step $step -Until $runner.Overall
            Read-HexSettingsApplyReply $reply.Output $reply.Exit $Candidate.manifest.protocol
            if ($runner.Active) { throw 'Settings apply left a process running.' }
        }

        $firstPid = 0
        foreach ($turn in 'start', 'relaunch') {
            $step = $turn
            $launch = Get-ProofLaunch $work $exe
            $resident = Start-ProofProcess $runner @launch -Argv @('app', '--hidden')
            $residentPid = Get-HexPairResidentPid $resident
            if (!$residentPid -or $residentPid -eq $firstPid) { throw 'Unexpected resident PID.' }
            if (!$firstPid) { $firstPid = $residentPid; $step = 'ready' }
            $readyDiagnostic = @{ predicate = 'launch' }
            $launch = Get-ProofLaunch $work $console
            $reply = Wait-ProofReady $runner @launch -Limit $Limits.Ready -CommandLimit $Limits.Command -Classify {
                param($reply)
                if ($reply.Exit -eq 3) { Read-HexNotRunningReply $reply.Output $reply.Exit; return 'not-running' }
                if ($reply.Exit -ne 0) {
                    Read-HexStatusErrorReply $reply.Output $reply.Exit $Candidate.manifest.protocol $readyDiagnostic
                    return
                }
                (Read-HexStatusReply $reply.Output $reply.Exit $Candidate $residentPid $seedModelId -Preparation:$Preparation).state
            } -ValidateLaunch { Assert-ProofNamespace $work.Root } -Diagnostic $readyDiagnostic
            $status = Read-HexStatusReply $reply.Output $reply.Exit $Candidate $residentPid $seedModelId -Preparation:$Preparation
            if ($turn -ceq 'start') { $before = $status }
            elseif (!$Preparation) {
                $step = 'probe'
                $launch = Get-ProofLaunch $work $probe -Probe
                $reply = Invoke-ProofCommand $runner @launch -Argv @($sidenote, $console, $audio) -Limit $Limits.Probe -Step $step
                $checks = Read-HexProbeReply $reply.Output $reply.Exit
            }
            $step = 'quit'
            $until = $runner.Deadline($Limits.Quit)
            $launch = Get-ProofLaunch $work $console
            $reply = Invoke-ProofCommand $runner @launch -Argv @('quit', '--json') -Limit $Limits.Command -Step $step -Until $until
            Read-HexQuitReply $reply.Output $reply.Exit
            if ((Wait-ProofProcess $runner $resident $until) -ne 0) { throw 'Resident exited unsuccessfully.' }
            Assert-HexPairEmpty $runner $until
            $step = 'stopped'
            $launch = Get-ProofLaunch $work $console
            $reply = Invoke-ProofCommand $runner @launch -Argv @('status', '--json') -Limit $Limits.Command -Step $step
            Read-HexNotRunningReply $reply.Output $reply.Exit
        }
        $step = 'final'
        Assert-ProofNamespace $work.Root
        Assert-HexPairFolder $versionFolder
        if ([Convert]::ToBase64String([IO.File]::ReadAllBytes($pointer)) -cne [Convert]::ToBase64String($pointerBytes)) {
            throw 'Version pointer changed.'
        }
        Assert-NoProofEscapes $runner $work
        if ($runner.Active -or !$runner.Remaining($runner.Overall)) { throw 'Proof job is not done.' }
        $projection = if ($Preparation) {
            [ordered]@{
                mode = 'prepare'; status = 'prepared'; target = $Target; capture_exercised = $false
                version = $evidence.version; source_commit = $evidence.source_commit; publish_run = $evidence.publish_run
                artifacts = $evidence.artifacts; before = $before.snapshot; after = $status.snapshot; relaunch_new_pid = $true
            }
        } else { New-HexPairProjection $evidence $Target $before $status $checks }
        if ($ModelSeedPath) { $projection.seed_verified = $true }
    } catch { $failure = $step }
    finally {
        if ($runner) {
            $cleanup = @{}
            try {
                try { Invoke-HexPairCleanup $cleanup 'stop' { Stop-HexPairJob $runner } }
                finally {
                    try { Invoke-HexPairCleanup $cleanup 'processes' { $runner.CloseProcesses(); $runner.Trace.Add('close-process') } }
                    finally {
                        try {
                            if ($work) {
                                Invoke-HexPairCleanup $cleanup 'files' { Close-ProofWorkspace $work; $runner.Trace.Add('release-files') }
                            }
                        } finally {
                            Invoke-HexPairCleanup $cleanup 'job' { $runner.Job.Dispose(); $runner.Trace.Add('close-job') }
                        }
                    }
                }
            } catch { if (!$failure) { $failure = "cleanup.$($cleanup.Stage)" } }
            finally {
                if ($null -ne $Trace) { $Trace.AddRange($runner.Trace) }
            }
        }
    }
    if ($Preparation -and $failure -ceq 'ready') {
        if ($readyDiagnostic.predicate -ceq 'reply') {
            $field = $readyDiagnostic.field
            if (!$field) { Throw-ProofFailure 'ready' }
            $last = if ($readyDiagnostic.state) { $readyDiagnostic.state } else { 'unknown' }
            throw "Hex pair qualification failed: ready.reply (field=$field; last=$last)."
        }
        $predicate = $readyDiagnostic.predicate
        if ($predicate -ceq 'status_command') {
            $exitCode = ([uint32]$readyDiagnostic.exit).ToString([Globalization.CultureInfo]::InvariantCulture)
            $predicate = "status_command ($exitCode; code=$($readyDiagnostic.code))"
        }
        $lastState = if ($readyDiagnostic.state) { " (last=$($readyDiagnostic.state))" }
        throw "Hex pair qualification failed: ready.$predicate$lastState."
    }
    if ($failure) { Throw-ProofFailure $failure }
    $projection
}
