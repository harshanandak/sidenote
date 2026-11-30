#Requires -Version 7.2
. (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1')
. (Join-Path $PSScriptRoot 'hex_qualification_inputs.ps1')

function Invoke-HexInstallerPreparation([string]$WorkRoot, [string]$InputDirectory, [string]$ContractJson, [string]$SourceCommit,
    $Limits = @{ Overall = 1200000; Install = 300000; Command = 20000; Ready = 20000; Quit = 20000 },
    [Collections.Generic.List[string]]$Trace, [string]$Leaf = [guid]::NewGuid().ToString('N')) {
    try {
        if (!$IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
            [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
            throw 'Preparation requires hosted Windows x64.'
        }
        $stage = Resolve-ProofWorkRoot $InputDirectory
        $contract = Assert-HexQualificationInputs $ContractJson 'prepare' $SourceCommit $stage
        $candidate = Get-HexCandidate 'dev-1782'
        $paths = @{
            Evidence = [IO.Path]::Combine($stage, 'evidence.json')
            Installer = [IO.Path]::Combine($stage, 'HexSetup.exe')
        }
    } catch { Throw-ProofFailure 'input' }
    try { Assert-HexQualificationPathChain $paths.Evidence }
    catch { Throw-ProofFailure 'evidence' }
    $result = Invoke-HexPairQualification $WorkRoot $paths $null $candidate $contract.target $Limits $Trace $Leaf -Preparation
    $result.sidenote_source_commit = $contract.sidenote.source_commit
    $result.public_audio_sha256 = $contract.public_speech.sha256
    $result
}
