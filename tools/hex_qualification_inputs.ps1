. (Join-Path $PSScriptRoot 'hex_qualification_contract.ps1')

function Assert-HexQualificationPathChain([string]$Path) {
    for ($entry = $Path; $entry; $entry = [IO.Path]::GetDirectoryName($entry)) {
        if ([IO.File]::GetAttributes($entry) -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Reparse point in qualification path.'
        }
    }
}

function Assert-HexQualificationFile([string]$Directory, [string]$Name, $Identity) {
    if ([string]::IsNullOrWhiteSpace($Directory) -or ![IO.Path]::IsPathFullyQualified($Directory)) {
        throw 'Qualification directory must be fully qualified.'
    }
    $path = [IO.Path]::GetFullPath((Join-Path $Directory $Name))
    if (![IO.File]::Exists($path)) { throw "Missing qualification file: $Name" }
    Assert-HexQualificationPathChain $path
    $file = [IO.File]::OpenRead($path)
    try {
        if ($file.Length -ne $Identity.bytes) { throw "Qualification file size mismatch: $Name" }
        $digest = [Security.Cryptography.SHA256]::Create()
        try { $sha = [Convert]::ToHexString($digest.ComputeHash($file)) }
        finally { $digest.Dispose() }
        if ($sha -ine $Identity.sha256) { throw "Qualification file SHA-256 mismatch: $Name" }
    } finally { $file.Dispose() }
}

function Assert-HexQualificationInputs([string]$Json, [string]$Mode, [string]$SourceCommit, [string]$Directory,
    [string]$ExpectedProducersJson) {
    $contract = Read-HexQualificationContract $Json $Mode $SourceCommit $ExpectedProducersJson
    Assert-HexQualificationFile $Directory 'HexSetup.exe' $contract.hex_files['HexSetup.exe']
    Assert-HexQualificationFile $Directory 'public-audio.wav' $contract.public_speech
    if ($Mode -ceq 'full') {
        Assert-HexQualificationFile $Directory 'sidenote.exe' $contract.sidenote
        Assert-HexQualificationFile $Directory 'public-probe.exe' $contract.probe
    }
    $contract
}

function Assert-HexQualificationInstalledImages([string]$Directory) {
    $pins = Get-HexQualificationPins
    foreach ($name in 'hex.exe', 'hex.com') {
        Assert-HexQualificationFile $Directory $name $pins.hex_files[$name]
    }
}

function Save-HexQualificationDownload([string]$StageRoot, $Artifact, [scriptblock]$Verify, [hashtable]$Diagnostic = @{},
    [switch]$AllowPinnedCdnRedirect, [int]$TimeoutMs = 120000) {
    if (!$IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted') {
        throw 'Qualification acquisition requires hosted Windows preparation.'
    }
    if ($Artifact.filename -cnotmatch '\A[A-Za-z0-9][A-Za-z0-9._-]*\z') { throw 'Invalid download filename.' }
    $runnerTemp = Get-HexStageRoot $env:RUNNER_TEMP
    $folder = Get-HexStageRoot $StageRoot
    $relative = [IO.Path]::GetRelativePath($runnerTemp, $folder)
    if ([IO.Path]::IsPathRooted($relative) -or $relative -match '\A\.\.(?:[/\\]|\z)' -or $relative -eq '.') {
        throw 'Qualification staging requires a dedicated runner temp subdirectory.'
    }
    $path = Join-Path $folder $Artifact.filename
    $client = New-HexDownloadClient -DisableCookies:$AllowPinnedCdnRedirect
    $downloaded = $false
    try {
        try {
            $null = Read-HexPinnedDownload $Artifact $path {
                param($request, $token)
                $client.SendAsync($request, [Net.Http.HttpCompletionOption]::ResponseHeadersRead, $token).GetAwaiter().GetResult()
            } $Verify -Keep -Diagnostic $Diagnostic -TimeoutMs $TimeoutMs -AllowPinnedCdnRedirect:$AllowPinnedCdnRedirect
            $downloaded = $true
        } finally { $client.Dispose() }
    } catch {
        # A verified file is owned here only after the downloader returns successfully.
        if ($downloaded) {
            $Diagnostic.predicate = 'retention'
            [IO.File]::Delete($path)
        }
        throw
    }
    $path
}

function Save-HexQualificationInstaller([string]$StageRoot) {
    $candidate = Get-HexCandidate 'dev-1782'
    $installer = Get-HexArtifacts $candidate.manifest | Where-Object {
        $_.target -ceq 'windows_x86_64' -and $_.kind -ceq 'installer'
    }
    Save-HexQualificationDownload $StageRoot $installer {
        param($path, $token)
        Read-HexArtifactSignature $path $candidate.manifest.signer $installer ${function:Read-HexAuthenticode} $token
    }
}

function Format-HexQualificationAcquisitionPredicate([hashtable]$Diagnostic) {
    $predicate = $Diagnostic.predicate
    if ([Array]::IndexOf(@('http_status', 'redirect_refused'), $predicate) -ge 0) {
        $status = $Diagnostic.status
        if ($status -isnot [int] -or $status -lt 100 -or $status -gt 599) { $status = 'unknown' }
        return "$predicate ($status)"
    }
    $allowed = 'pin_or_staging', 'url', 'transport', 'size', 'digest', 'retention', 'redirect_host', 'redirect_count'
    if ([Array]::IndexOf($allowed, $predicate) -ge 0) { return $predicate }
    'pin_or_staging'
}

function Save-HexQualificationPublicArchive {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$StageRoot)

    $diagnostic = @{ predicate = 'pin_or_staging'; status = 0 }
    try {
        $speech = (Get-HexQualificationPins).public_speech
        Save-HexQualificationDownload $StageRoot @{
            target = 'public_speech'; kind = 'archive'; filename = 'fleurs-en-us-test.tar.gz'
            url = $speech.archive_url; bytes = $speech.archive_bytes; sha256 = $speech.archive_sha256
        } -Diagnostic $diagnostic -AllowPinnedCdnRedirect
    } catch {
        throw "Hex archive acquisition failed: $(Format-HexQualificationAcquisitionPredicate $diagnostic)."
    }
}

function Save-HexQualificationModel {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$StageRoot)

    $diagnostic = @{ predicate = 'pin_or_staging'; status = 0 }
    try {
        $model = Get-HexQualificationModelPin
        $null = Save-HexQualificationDownload $StageRoot $model -Diagnostic $diagnostic -TimeoutMs 600000 -AllowPinnedCdnRedirect
    } catch {
        throw "Hex model acquisition failed: $(Format-HexQualificationAcquisitionPredicate $diagnostic)."
    }
}
