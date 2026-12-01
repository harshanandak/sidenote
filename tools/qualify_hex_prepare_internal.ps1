#Requires -Version 7.2
. (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1')
. (Join-Path $PSScriptRoot 'hex_qualification_inputs.ps1')

function Invoke-HexInstallerPreparation([string]$WorkRoot, [string]$InputDirectory, [string]$ContractJson, [string]$SourceCommit,
    $Limits = @{ Overall = 1200000; Install = 300000; Command = 20000; Ready = 20000; Quit = 20000 },
    [Collections.Generic.List[string]]$Trace, [string]$Leaf = [guid]::NewGuid().ToString('N'), [string]$ModelSeedPath,
    [hashtable]$WorkspaceAcquisition) {
    try {
        if (!$IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
            [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
            throw 'Preparation requires hosted Windows x64.'
        }
        $stage = Resolve-ProofWorkRoot $InputDirectory
        $contract = Assert-HexQualificationInputs $ContractJson 'prepare' $SourceCommit $stage
        if ($ModelSeedPath) {
            if (!(Test-HexQualificationModelPin $contract.hex_model) -or
                ![string]::Equals($ModelSeedPath, [IO.Path]::Combine($stage, $contract.hex_model.filename), [StringComparison]::OrdinalIgnoreCase) -or
                ![IO.File]::Exists($ModelSeedPath)) { throw 'Invalid preparation seed identity or path.' }
            Assert-HexQualificationFile ([IO.Path]::GetDirectoryName($ModelSeedPath)) ([IO.Path]::GetFileName($ModelSeedPath)) $contract.hex_model
        }
        $candidate = Get-HexCandidate 'dev-1782'
        $paths = @{
            Evidence = [IO.Path]::Combine($stage, 'evidence.json')
            Installer = [IO.Path]::Combine($stage, 'HexSetup.exe')
        }
    } catch { Throw-ProofFailure 'input' }
    try { Assert-HexQualificationPathChain $paths.Evidence }
    catch { Throw-ProofFailure 'evidence' }
    $result = Invoke-HexPairQualification $WorkRoot $paths $null $candidate $contract.target $Limits $Trace $Leaf -Preparation `
        -ModelSeedPath $ModelSeedPath -WorkspaceAcquisition $WorkspaceAcquisition
    $result.sidenote_source_commit = $contract.sidenote.source_commit
    $result.public_audio_sha256 = $contract.public_speech.sha256
    if (!$ModelSeedPath) { return $result }
    if ($result.seed_verified -isnot [bool] -or !$result.seed_verified) { Throw-ProofFailure 'final' }

    $public = [ordered]@{
        mode = $result.mode; status = $result.status; target = $result.target; capture_exercised = $result.capture_exercised
        version = $result.version; source_commit = $result.source_commit; publish_run = $result.publish_run
        sidenote_source_commit = $result.sidenote_source_commit; public_audio_sha256 = $result.public_audio_sha256
        seed_verified = $true; relaunch_new_pid = $result.relaunch_new_pid
        artifacts = @(foreach ($artifact in $result.artifacts) {
            [ordered]@{
                target = $artifact.target; kind = $artifact.kind; bytes = $artifact.bytes; sha256 = $artifact.sha256
                signature = [ordered]@{ status = $artifact.signature.status; timestamped = $artifact.signature.timestamped }
            }
        })
    }
    foreach ($turn in 'before', 'after') {
        $snapshot = $result[$turn]
        $public[$turn] = [ordered]@{
            app_version = $snapshot.app_version; protocol = $snapshot.protocol
            model_id = $snapshot.model_id; listener_running = $snapshot.listener_running
        }
    }
    $public
}
