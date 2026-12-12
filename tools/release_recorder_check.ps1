#Requires -Version 7.4
[CmdletBinding(DefaultParameterSetName = 'Package')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Test')][switch]$SelfTest,
    [Parameter(Mandatory, ParameterSetName = 'Package')][string]$PackageDirectory,
    [Parameter(Mandatory, ParameterSetName = 'Package')][string]$ExpectedTag
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-Field($Verdict, [string]$Name) {
    if ($Verdict -isnot [Collections.IDictionary] -or -not $Verdict.Contains($Name)) {
        throw "Recorder verdict is missing field: $Name."
    }
    $Verdict[$Name]
}

function Assert-Verdict($Verdict) {
    if ((Get-Field $Verdict 'ok') -ne $true) { throw 'Recorder verdict did not report ok.' }
    if ((Get-Field $Verdict 'stored_recorder_choice') -cne 'hex') {
        throw 'Recorder verdict did not read the seeded recorder_choice preference.'
    }
    if ((Get-Field $Verdict 'effective_recorder') -cne 'native') {
        throw 'Recorder verdict did not select the built-in recorder.'
    }
    if ((Get-Field $Verdict 'backend_kind') -cne 'native') {
        throw 'Recorder verdict backend is not the built-in recorder.'
    }
    if ((Get-Field $Verdict 'worker_present') -ne $true) {
        throw 'Recorder verdict did not find sidenote-asr.exe beside the app.'
    }
    if ((Get-Field $Verdict 'engine_launched') -ne $true) {
        throw 'Recorder verdict did not launch sidenote-asr.exe.'
    }
    $backends = @(Get-Field $Verdict 'engine_backends')
    if ($backends -cnotcontains 'cpu') {
        throw 'Recorder verdict engine did not report the cpu backend.'
    }
    if ((Get-Field $Verdict 'engine_transcribe_probe') -cne 'not_loaded_no_model') {
        throw 'Recorder verdict engine did not answer the silent probe chunk as expected.'
    }
    $availability = [string](Get-Field $Verdict 'availability')
    if ($availability -imatch 'hex') {
        throw 'Recorder availability names Hex instead of a built-in prerequisite.'
    }
    if ((Get-Field $Verdict 'recorder_ready') -ne $true -and $availability -cnotmatch '(?i)gguf|model|worker') {
        throw 'Recorder availability does not name a built-in prerequisite.'
    }
    if ((Get-Field $Verdict 'hex_dirs_absent') -ne $true) {
        throw 'Recorder verdict found a Hex models folder.'
    }
    if ((Get-Field $Verdict 'hex_process_started') -ne $false) {
        throw 'Recorder verdict started a Hex process.'
    }
    $spawned = @(Get-Field $Verdict 'spawned_processes' | ForEach-Object { [string]$_ })
    if ($spawned -cnotcontains 'sidenote-asr.exe') {
        throw 'Recorder verdict did not spawn sidenote-asr.exe.'
    }
    foreach ($name in $spawned) {
        if ($name -imatch 'hex') { throw 'Recorder verdict spawned a Hex process.' }
    }
}

function Assert-VerdictRejected($Verdict, [string]$Case) {
    try { Assert-Verdict $Verdict } catch { return }
    throw "Recorder verdict assertion accepted the invalid case: $Case."
}

function Copy-VerifiedPackageFiles([string]$Directory, [string]$Feed) {
    $manifest = Get-Item -LiteralPath (Join-Path $Directory 'SHA256SUMS')
    [void][IO.Directory]::CreateDirectory($Feed)
    $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($line in [IO.File]::ReadAllLines($manifest.FullName)) {
        if ($line -cnotmatch '\A([0-9A-Fa-f]{64})  ([A-Za-z0-9][A-Za-z0-9._-]*)\z') {
            throw 'Invalid SHA256SUMS entry.'
        }
        $hash, $name = $Matches[1], $Matches[2]
        if ($name -ieq 'SHA256SUMS' -or -not $names.Add($name)) { throw "Unexpected SHA256SUMS entry: $name." }
        $file = Get-Item -LiteralPath (Join-Path $Directory $name)
        if ($file -isnot [IO.FileInfo] -or $file.Name -cne $name -or
            ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Expected a regular package file: $name."
        }
        $copy = Join-Path $Feed $name
        Copy-Item -LiteralPath $file.FullName -Destination $copy
        if ((Get-FileHash -LiteralPath $copy).Hash -ine $hash) { throw "SHA256SUMS mismatch: $name." }
    }
    if (-not $names.Count) { throw 'SHA256SUMS is empty.' }
    $unlisted = @(Get-ChildItem -LiteralPath $Directory -Force | Where-Object { $_.Name -cne 'SHA256SUMS' -and -not $names.Contains($_.Name) })
    if ($unlisted.Count) { throw "Unlisted package file: $($unlisted[0].Name)." }
}

function Get-PackageInfo([string]$Directory, [string]$Tag) {
    $full = @(Get-ChildItem -LiteralPath $Directory -File -Filter '*-full.nupkg')
    if ($full.Count -ne 1 -or $full[0].Name -cnotmatch
        '\Asidenote-(\d+\.\d+\.\d+(?:-dev\.(?:0|[1-9]\d*)(?:\.main\.[1-9]\d*)?)?)-(stable|dev|latest)-full\.nupkg\z') {
        throw 'Expected one versioned Sidenote full package.'
    }
    $version, $channel = $Matches[1], $Matches[2]
    $expectedChannel = if ($version.Contains('.main.')) { 'latest' } elseif ($version.Contains('-dev.')) { 'dev' } else { 'stable' }
    if ($channel -cne $expectedChannel -or ($Tag -and $Tag -cne "v$version")) {
        throw 'The package version or channel does not match the release.'
    }
    return @{ Version = $version; Channel = $channel; Full = $full[0] }
}

function Expand-Package([IO.FileInfo]$Package, [string]$Destination) {
    $archive = [IO.Compression.ZipFile]::OpenRead($Package.FullName)
    try {
        $entries = @($archive.Entries | Where-Object { $_.FullName -cmatch '\Alib/[^/]+/.+' })
        $prefixes = @($entries | ForEach-Object { ($_.FullName -split '/')[0..1] -join '/' } | Select-Object -Unique)
        if ($prefixes.Count -ne 1) { throw 'Expected one lib folder in the full package.' }
        $prefix = $prefixes[0]
        foreach ($name in @('sidenote.exe', 'sidenote-asr.exe')) {
            $matching = @($entries | Where-Object FullName -CEQ "$prefix/$name")
            if ($matching.Count -ne 1) { throw "Expected one $name in the full package." }
        }
        foreach ($entry in $entries) {
            if (-not $entry.Name) { continue }
            $relative = $entry.FullName.Substring($prefix.Length + 1).Replace('/', [IO.Path]::DirectorySeparatorChar)
            if ($relative.Split([IO.Path]::DirectorySeparatorChar) -contains '..') {
                throw 'Package entry escapes the install folder.'
            }
            $target = Join-Path $Destination $relative
            [void][IO.Directory]::CreateDirectory((Split-Path -Parent $target))
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $false)
        }
    } finally { $archive.Dispose() }
}

function Assert-NoHex([string]$AppData, [string]$LocalAppData) {
    foreach ($path in @(
        (Join-Path $AppData 'hex'),
        (Join-Path $LocalAppData 'hex'),
        (Join-Path $LocalAppData 'hex/models')
    )) {
        if (Test-Path -LiteralPath $path) { throw "Hex folder must be absent: $path." }
    }
    $processes = @(Get-CimInstance Win32_Process -Filter "Name = 'hex.exe' OR Name = 'hex.com'")
    if ($processes.Count) { throw 'A Hex process is running on the runner.' }
}

function Invoke-SelfCheckProcess($Fixture, [string]$Exe) {
    $start = [Diagnostics.ProcessStartInfo]::new($Exe)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.WorkingDirectory = Split-Path -Parent $Exe
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.ArgumentList.Add('--self-check-recorder')
    $start.ArgumentList.Add('--data-dir')
    $start.ArgumentList.Add($Fixture.Data)
    foreach ($entry in $Fixture.Env.GetEnumerator()) { $start.Environment[$entry.Key] = $entry.Value }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit(120000)) {
            $process.Kill($true)
            $process.WaitForExit()
            throw 'Timed out running the packaged recorder self-check.'
        }
        $out = $stdout.GetAwaiter().GetResult()
        $err = $stderr.GetAwaiter().GetResult()
        if ($process.ExitCode -ne 0) {
            Write-Host $out
            Write-Host $err
            throw "Packaged recorder self-check exited with code $($process.ExitCode)."
        }
        $lines = @($out -split '\r?\n' | Where-Object { $_ })
        if ($lines.Count -ne 1) { throw 'Packaged recorder self-check did not print exactly one verdict line.' }
        return ($lines[0] | ConvertFrom-Json -AsHashtable -NoEnumerate)
    } finally { $process.Dispose() }
}

function Invoke-SelfTest([string]$Root) {
    $good = @{
        ok = $true; stored_recorder_choice = 'hex'; effective_recorder = 'native'
        backend_kind = 'native'; worker_present = $true; engine_launched = $true
        engine_backends = @('cpu'); engine_transcribe_probe = 'not_loaded_no_model'
        availability = 'Built-in recorder is unavailable: missing a downloaded GGUF speech model.'
        recorder_ready = $false; hex_dirs_absent = $true; hex_process_started = $false
        spawned_processes = @('sidenote-asr.exe')
    }
    Assert-Verdict $good
    $ready = $good.Clone(); $ready.recorder_ready = $true; $ready.availability = 'ready'
    Assert-Verdict $ready
    foreach ($case in @('effective', 'hexname', 'notok', 'spawned', 'hexdirs', 'stored')) {
        $bad = $good.Clone()
        switch ($case) {
            'effective' { $bad.effective_recorder = 'hex' }
            'hexname' { $bad.availability = 'Missing Hex.' }
            'notok' { $bad.ok = $false }
            'spawned' { $bad.spawned_processes = @('hex.exe') }
            'hexdirs' { $bad.hex_dirs_absent = $false }
            'stored' { $bad.stored_recorder_choice = 'native' }
        }
        Assert-VerdictRejected $bad $case
    }
    $infoDir = Join-Path $Root 'packages'
    [void][IO.Directory]::CreateDirectory($infoDir)
    [IO.File]::WriteAllText((Join-Path $infoDir 'sidenote-0.1.0-dev.5-dev-full.nupkg'), 'fixture')
    $info = Get-PackageInfo $infoDir 'v0.1.0-dev.5'
    if ($info.Version -cne '0.1.0-dev.5' -or $info.Channel -cne 'dev') {
        throw 'Package identity fixture did not resolve.'
    }
    try { Get-PackageInfo $infoDir 'v0.1.0-dev.4'; throw 'Package tag mismatch was accepted.' }
    catch {
        if ($_.Exception.Message -cne 'The package version or channel does not match the release.') { throw }
    }
    $data = Join-Path $Root 'data'
    [void][IO.Directory]::CreateDirectory((Join-Path $data 'local'))
    [IO.File]::WriteAllText((Join-Path $data 'local/ui.json'), '{"recorder_choice":"hex"}' + "`n")
    $seeded = Get-Content -LiteralPath (Join-Path $data 'local/ui.json') -Raw | ConvertFrom-Json -AsHashtable -NoEnumerate
    if ($seeded['recorder_choice'] -cne 'hex') { throw 'Seeded recorder preference did not round-trip.' }
    Write-Output 'Release recorder check self-test passed.'
}

$root = [IO.Directory]::CreateTempSubdirectory('sidenote-recorder-check-')
try {
    if ($SelfTest) { Invoke-SelfTest $root.FullName; return }

    if (-not $IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted') {
        throw 'Run the recorder check only on a GitHub-hosted Windows runner.'
    }
    Assert-NoHex $env:APPDATA $env:LOCALAPPDATA

    $packageDir = (Resolve-Path -LiteralPath $PackageDirectory).Path
    . (Join-Path $PSScriptRoot 'release_ci.ps1') -LoadHelpers
    $feed = Join-Path $root.FullName 'feed'
    Copy-VerifiedPackageFiles $packageDir $feed
    $info = Get-PackageInfo $feed $ExpectedTag
    $assets = @(Get-ReleaseAssets $feed $info.Version $info.Channel)
    Write-Output "Verified $($info.Full.Name) against the release index."

    $profile = Join-Path $root.FullName 'profile'
    $roaming = Join-Path $profile 'roaming'
    $local = Join-Path $profile 'local'
    $data = Join-Path $root.FullName 'data'
    $meetings = Join-Path $root.FullName 'meetings'
    $install = Join-Path $root.FullName 'install/current'
    foreach ($directory in @($roaming, $local, (Join-Path $profile 'home'), $data, $meetings, $install,
            (Join-Path $root.FullName 'tmp'), (Join-Path $root.FullName 'peers'))) {
        [void][IO.Directory]::CreateDirectory($directory)
    }
    Assert-NoHex $roaming $local

    [void][IO.Directory]::CreateDirectory((Join-Path $data 'local'))
    [IO.File]::WriteAllText((Join-Path $data 'local/ui.json'), '{"recorder_choice":"hex"}' + "`n")

    Expand-Package $info.Full $install
    Write-Output "Extracted the packaged build to $install."

    $fixture = @{
        Data = $data
        Env = @{
            USERPROFILE = Join-Path $profile 'home'
            APPDATA = $roaming
            LOCALAPPDATA = $local
            TEMP = Join-Path $root.FullName 'tmp'
            TMP = Join-Path $root.FullName 'tmp'
            SIDENOTE_DATA_DIR = $data
            SIDENOTE_HEX_DIR = $meetings
            SIDENOTE_PEERS_DIR = Join-Path $root.FullName 'peers'
            HEX_APPLICATION_SUPPORT_DIR = ''
        }
    }
    $verdict = Invoke-SelfCheckProcess $fixture (Join-Path $install 'sidenote.exe')
    Write-Output "Recorder verdict: $($verdict | ConvertTo-Json -Compress -Depth 10)"
    Assert-Verdict $verdict

    Assert-NoHex $roaming $local
    Assert-NoHex $env:APPDATA $env:LOCALAPPDATA
    Write-Output "Verified the packaged app selects the built-in recorder with no Hex installed (availability: $($verdict['availability']))."
} finally {
    $root.Delete($true)
}
