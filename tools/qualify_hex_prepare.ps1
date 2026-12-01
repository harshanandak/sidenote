#Requires -Version 7.2
param([string]$PythonExe)

$ErrorActionPreference = 'Stop'
$step = 'input'
$owned = $failure = $modelFailure = $null
$workspaceAcquisition = @{}
$evidenceJson = $null
try {
    $sha = $env:GITHUB_SHA
    if ($MyInvocation.InvocationName -eq '.' -or !$IsWindows -or
        $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
        $env:GITHUB_EVENT_NAME -cne 'workflow_dispatch' -or $env:GITHUB_REF -cne 'refs/heads/main' -or
        $env:GITHUB_REF_PROTECTED -cne 'true' -or $sha -cnotmatch '\A(?!0{40})[0-9a-f]{40}\z' -or
        [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64' -or
        !$PythonExe -or ![IO.Path]::IsPathFullyQualified($PythonExe) -or ![IO.File]::Exists($PythonExe)) {
        throw 'Invalid preparation invocation.'
    }
    # Bootstrap process capture here. Qualification dependencies load only after HEAD matches.
    . (Join-Path $PSScriptRoot 'hex_proof_worker.ps1') *> $null
    $checkout = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
    $git = (Get-Command git.exe -CommandType Application -TotalCount 1).Source
    $start = [Diagnostics.ProcessStartInfo]::new($git)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($arg in '-C', $checkout, 'rev-parse', '--verify', 'HEAD') { $start.ArgumentList.Add($arg) }
    $commit = Invoke-HexProofWorker $start 5000 4KB 4KB -RetainStderr
    if ($commit.Error -or $commit.Output -cnotmatch '\A[0-9a-f]{40}\r?\n\z' -or $commit.Output.Substring(0, 40) -cne $sha) {
        throw 'Checkout does not match the dispatch commit.'
    }

    $step = 'load'
    . (Join-Path $PSScriptRoot 'hex_proof_status_field.ps1')
    . (Join-Path $PSScriptRoot 'qualify_hex_prepare_internal.ps1') *> $null
    . (Join-Path $PSScriptRoot 'hex_prepare_entry_tools.ps1') *> $null

    $step = 'stage'
    $runnerTemp = Resolve-ProofWorkRoot $env:RUNNER_TEMP
    $owned = [IO.Directory]::CreateDirectory((Join-Path $runnerTemp ('hex-prepare-' + [guid]::NewGuid().ToString('N')))).FullName
    $inputsDir = [IO.Directory]::CreateDirectory((Join-Path $owned 'inputs')).FullName
    $proofRoot = [IO.Directory]::CreateDirectory((Join-Path $owned 'proof')).FullName

    $step = 'archive'
    $null = Save-HexQualificationPublicArchive $inputsDir

    $step = 'python'
    $versionCheck = 'import sys; sys.exit(sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 11))'
    $null = Invoke-HexPreparationTool $PythonExe @('-I', '-c', $versionCheck) $owned 15000
    $venv = Join-Path $owned 'venv'
    $null = Invoke-HexPreparationTool $PythonExe @('-I', '-m', 'venv', $venv) $owned 120000
    $python = Join-Path $venv 'Scripts\python.exe'
    $lock = Join-Path $PSScriptRoot 'hex_prepare_speech_requirements.txt'
    $arguments = '-I', '-m', 'pip', '--isolated', 'install', '--quiet', '--no-input', '--disable-pip-version-check',
        '--index-url', 'https://pypi.org/simple', '--require-hashes', '--only-binary', ':all:', '-r', $lock
    $null = Invoke-HexPreparationTool $python $arguments $owned 180000

    $step = 'speech'
    $normalizer = Join-Path $PSScriptRoot 'hex_prepare_speech.py'
    $null = Invoke-HexPreparationTool $python @('-I', $normalizer, $inputsDir) $owned 150000
    $contract = Get-HexQualificationPins
    Assert-HexQualificationFile $inputsDir 'public-audio.wav' $contract.public_speech

    $step = 'artifacts'
    $artifactProof = Join-Path $PSScriptRoot 'qualify_hex_artifacts.ps1'
    $pwsh = Join-Path $PSHOME 'pwsh.exe'
    $arguments = '-NoProfile', '-NonInteractive', '-File', $artifactProof, '-Candidate', 'dev-1782', '-StageRoot', $inputsDir
    $artifactJson = Invoke-HexPreparationTool $pwsh $arguments $owned 750000
    [IO.File]::WriteAllText((Join-Path $inputsDir 'evidence.json'), $artifactJson)

    $step = 'model'
    $null = Save-HexQualificationModel $inputsDir
    $modelSeedPath = [IO.Path]::Combine($inputsDir, $contract.hex_model.filename)

    $step = 'installer'
    $null = Save-HexQualificationInstaller $inputsDir
    $contract.mode = 'prepare'
    $contract.sidenote = @{ source_commit = $sha }
    $contractJson = $contract | ConvertTo-Json -Depth 8

    $step = 'observe'
    $leaf = [guid]::NewGuid().ToString('N')
    $result = Invoke-HexInstallerPreparation $proofRoot $inputsDir $contractJson $sha -Leaf $leaf -ModelSeedPath $modelSeedPath `
        -WorkspaceAcquisition $workspaceAcquisition
    if ($result.mode -cne 'prepare' -or $result.status -cne 'prepared' -or
        $result.seed_verified -isnot [bool] -or !$result.seed_verified -or
        $result.capture_exercised -isnot [bool] -or $result.capture_exercised) { throw 'Invalid preparation result.' }
    $evidenceJson = $result | ConvertTo-Json -Depth 8
} catch {
    $failure = $step
    if ($step -cin 'archive', 'model') {
        $predicate = if ($_.Exception.Message -cmatch (
                '\AHex (archive|model) acquisition failed: (pin_or_staging|url|transport|size|digest|retention|redirect_host|redirect_count|' +
                'http_status \((?:[1-5][0-9]{2}|unknown)\)|redirect_refused \(3[0-9]{2}\))\.\z') -and $Matches[1] -ceq $step) { $Matches[2] }
        if ($step -ceq 'model') {
            if (!$predicate) { $predicate = 'pin_or_staging' }
            $modelFailure = "Hex model acquisition failed: $predicate."
        } elseif ($predicate) { $failure = "archive.$predicate" }
    }
    if ($step -ceq 'observe' -and $_.Exception.Message -cmatch (
            '\AHex pair qualification failed: (input|admit|stage|evidence|install|verify-install|start|ready|quit|stopped|relaunch|final|' +
            'cleanup\.(?:stop|processes|files|job)|' +
            'ready\.(?:(?:launch|expired|status_command \((?:unknown|(?<statusExit>[1-9][0-9]{0,9}); ' +
            'code=(?:transport|version-mismatch|not-ready|json|unknown))\))' +
            '(?: \(last=(?:ready|preparing|not-running|not-ready|capture-unknown)\))?|reply \(field=(?:' +
            (Get-ProofStatusFieldPattern) + '); last=(?:ready|preparing|not-running|not-ready|capture-unknown|unknown)\)))\.\z')) {
        [uint32]$statusExit = 0
        if (!$Matches.ContainsKey('statusExit') -or
            ([uint32]::TryParse($Matches.statusExit, [ref]$statusExit) -and $statusExit -ne 3)) {
            $failure = $Matches[1]
        }
    }
} finally {
    if ($owned) {
        if ($workspaceAcquisition.Root) {
            try { Clear-ProofShellDirectoryReadOnly $workspaceAcquisition.Root }
            catch { if (!$failure) { $failure = 'cleanup.root.shell_attrs' } }
        }
        try { [IO.Directory]::Delete($owned, $true) }
        catch {
            if (!$failure) {
                $reason = Get-ProofRootCleanupReason $_.Exception
                $failure = 'cleanup.root.' + $reason
                if ($reason -ceq 'io_generic') {
                    try {
                        $suffix = @(Get-ProofRootCleanupResidual $owned 2>$null 3>$null 4>$null 5>$null 6>$null)
                        $pattern = '\A(?:(?:root|inputs|venv|proof|child_profile|other)\.readonly_dir|' +
                            '(?:inputs|venv|proof|child_profile|other|none|unknown)\.unknown)\z'
                        if ($suffix.Count -eq 1 -and $suffix[0] -is [string] -and $suffix[0] -cmatch $pattern) { $failure += '.' + $suffix[0] }
                    } catch { }
                }
            }
        }
    }
}
if ($failure) {
    $message = if ($modelFailure) { $modelFailure } else { "Hex installer preparation failed: $failure." }
    [Console]::Error.WriteLine($message)
    exit 1
}
$evidenceJson
