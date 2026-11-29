$ErrorActionPreference = 'Stop'
$mutex = $null
function Write-Diagnostic([string]$Outcome, [string]$Native = '-') {
    if (-not $env:SIDENOTE_PIPELINE_DIAGNOSTIC) { return }
    try {
        $path = $env:SIDENOTE_PIPELINE_DIAGNOSTIC
        # Publish a whole record without a durable flush on each installer operation.
        [IO.File]::WriteAllText("$path.tmp", "$script:stage|$Outcome|$script:target|$Native")
        [IO.File]::Replace("$path.tmp", $path, [NullString]::Value)
    } catch { }
}
function Set-Context([string]$Stage, [string]$Target = '-', [string]$Reason = 'invalid') {
    $script:stage = $Stage; $script:target = $Target; $script:reason = $Reason
    Write-Diagnostic 'in_progress'
}
$held = $false
function Write-Durable([string]$Path, [byte[]]$Bytes) {
    $file = [IO.FileStream]::new($Path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write,
        [IO.FileShare]::None, 4096, [IO.FileOptions]::WriteThrough)
    try { $file.Write($Bytes, 0, $Bytes.Length); $file.Flush($true) } finally { $file.Dispose() }
}
function Hash-Bytes([byte[]]$Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { ([BitConverter]::ToString($sha.ComputeHash($Bytes))).Replace('-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}
function Verify-Generation($Selection) {
    Set-Context pointer_selection '.pipeline-current.json'
    if ($Selection.generation -cnotmatch '\A(?:generation|legacy)-[0-9a-f]{32}\z' -or
        $Selection.manifest_sha256 -cnotmatch '\A[0-9a-f]{64}\z') { throw 'Invalid selection' }
    $folder = Join-Path $generations $Selection.generation
    $manifestPath = Join-Path $folder '.generation.json'
    Set-Context manifest_read '.generation.json'
    if ((Get-Item -LiteralPath $manifestPath).Length -gt 8192 -or
        (Get-FileHash -LiteralPath $manifestPath -Algorithm SHA256).Hash -ine $Selection.manifest_sha256) { throw 'Invalid manifest' }
    $manifest = [IO.File]::ReadAllText($manifestPath) | ConvertFrom-Json
    $members = if ($manifest.files.PSObject.Properties.Name -ccontains 'job-contract.json') { $names } else { $legacyNames }
    if ($manifest.schema -cne 'sidenote.pipeline/1' -or @($manifest.files.PSObject.Properties).Count -ne $members.Count) { throw 'Invalid manifest' }
    foreach ($property in $manifest.files.PSObject.Properties) {
        if ($property.Name -cnotin $members) { throw 'Invalid manifest' }
    }
    foreach ($name in $members) {
        Set-Context member_read $name hash_mismatch
        if ($manifest.files.$name -cnotmatch '\A[0-9a-f]{64}\z' -or
            (Get-FileHash -LiteralPath (Join-Path $folder $name) -Algorithm SHA256).Hash -ine $manifest.files.$name) { throw 'Generation incomplete' }
    }
    return $manifest
}
function New-Generation([string]$Version, $Files, $Hashes, [string]$Prefix, [string[]]$Members) {
    $id = $Prefix + '-' + [guid]::NewGuid().ToString('N')
    $folder = Join-Path $generations $id
    Set-Context generation_create
    New-Item -ItemType Directory -Path $folder | Out-Null
    foreach ($name in $Members) {
        Set-Context member_stage $name hash_mismatch
        $path = Join-Path $folder $name
        Write-Durable $path $Files[$name]
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ine $Hashes[$name]) { throw 'Hash mismatch' }
    }
    # The seal is written last, after all expected bytes have been verified.
    $manifest = @{schema='sidenote.pipeline/1'; version=$Version; files=$Hashes} | ConvertTo-Json -Depth 5
    $manifestPath = Join-Path $folder '.generation.json'
    Set-Context manifest_stage '.generation.json'
    Write-Durable $manifestPath $utf8.GetBytes($manifest)
    $selection = @{generation=$id; manifest_sha256=(Get-FileHash -LiteralPath $manifestPath -Algorithm SHA256).Hash.ToLowerInvariant()}
    [void](Verify-Generation $selection)
    return $selection
}
function Publish-Pointer($Current, $Previous) {
    Set-Context pointer_publish '.pipeline-current.json'
    $json = @{schema='sidenote.pipeline/1'; current=$Current; previous=$Previous} | ConvertTo-Json -Depth 5
    $temp = Join-Path $root ('.pipeline-pointer-' + [guid]::NewGuid().ToString('N') + '.tmp')
    Write-Durable $temp $utf8.GetBytes($json)
    if ([IO.File]::Exists($pointerPath)) {
        [IO.File]::Replace($temp, $pointerPath, (Join-Path $root '.pipeline-current.previous.json'))
    } else { [IO.File]::Move($temp, $pointerPath) }
}
try {
    Set-Context initialize
    [Console]::InputEncoding = New-Object Text.UTF8Encoding($false)
    $utf8 = New-Object Text.UTF8Encoding($false)
    $mutex = New-Object Threading.Mutex($false, 'Local\SidenotePipelineInstall')
    Set-Context mutex
    try { $held = $mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $held = $true }
    if (-not $held) { $script:reason = 'busy'; throw 'Installation busy' }
    Set-Context input
    $payload = [Console]::In.ReadToEnd() | ConvertFrom-Json
    Set-Context profile 'scripts/root'
    if (-not $env:USERPROFILE) { throw 'User profile missing' }
    $root = Join-Path $env:USERPROFILE '.config\hex\scripts'
    $pointerPath = Join-Path $root '.pipeline-current.json'
    $entryPath = Join-Path $root 'hex-meeting-watch.ps1'
    if (-not [IO.File]::Exists($pointerPath) -and -not [IO.File]::Exists($entryPath)) { Write-Diagnostic 'not_configured'; exit 3 }
    foreach ($setting in @('HEX_MEETING_PROJECT','HEX_MEETING_PROJECT_PATTERN','HEX_MEETING_PROJECT_CONTEXT_PATTERN',
        'HEX_MEETING_KB_REPO','HEX_MEETING_OWNER_NAME','HEX_MEETING_COMPANY_NAME','HEX_MEETING_PRODUCT_NAME','HEX_TE_ASR_MODEL')) {
        Set-Context settings $setting
        $value = [Environment]::GetEnvironmentVariable($setting)
        if (-not $value) { $value = [Environment]::GetEnvironmentVariable($setting, 'User') }
        if (-not $value) { $script:reason = 'missing_setting'; throw 'Private settings missing' }
    }
    $names = @('hex-meeting-compare-delayed.ps1','hex-meeting-compare-granola.py','hex-meeting-english.ps1',
        'hex-meeting-notes.ps1','hex-meeting-publish.py','hex-meeting-quick-title.ps1','hex-meeting-render.py',
        'hex-meeting-tasks.py','hex-meeting-watch.ps1','hex-pipeline-cli.ps1','hex-pipeline-run.py','job-contract.json',
        'meeting-audio.py','meeting-notes-prompt.md','meeting-translate-prompt.md')
    $legacyNames = @($names | Where-Object { $_ -cne 'job-contract.json' })
    Set-Context bundle
    if (@($payload.files.PSObject.Properties).Count -ne $names.Count -or
        @($payload.hashes.PSObject.Properties).Count -ne $names.Count -or -not $payload.version -or -not $payload.entry) { throw 'Invalid bundle' }
    $files = @{}; $hashes = @{}
    foreach ($name in $names) {
        Set-Context bundle $name
        if ($payload.files.$name -isnot [string] -or -not $payload.files.$name -or $payload.hashes.$name -cnotmatch '\A[0-9a-f]{64}\z') { throw 'Invalid bundle' }
        $files[$name] = $utf8.GetBytes($payload.files.$name); $hashes[$name] = $payload.hashes.$name
        if ((Hash-Bytes $files[$name]) -cne $hashes[$name]) { $script:reason = 'hash_mismatch'; throw 'Invalid bundle' }
    }
    Set-Context bundle 'hex-meeting-watch.ps1' hash_mismatch
    $entryBytes = $utf8.GetBytes($payload.entry)
    if ((Hash-Bytes $entryBytes) -cne $payload.entry_hash) { throw 'Invalid entry' }
    $generations = Join-Path $root '.pipeline-generations'
    Set-Context generation_create
    New-Item -ItemType Directory -Path $generations -Force | Out-Null
    if ([IO.File]::Exists($pointerPath)) {
        Set-Context pointer_read '.pipeline-current.json'
        if ((Get-Item -LiteralPath $pointerPath).Length -gt 2048) { throw 'Invalid pointer' }
        $pointer = [IO.File]::ReadAllText($pointerPath) | ConvertFrom-Json
        if ($pointer.schema -cne 'sidenote.pipeline/1') { throw 'Invalid pointer' }
        $current = $pointer.current
        $manifest = Verify-Generation $current
    } else {
        # Preserve exact owner bytes before changing the sole legacy entrypoint.
        $backup = Join-Path (Join-Path $root '.pipeline-backups') ([guid]::NewGuid().ToString('N'))
        Set-Context legacy_backup 'scripts/backups'
        New-Item -ItemType Directory -Path $backup | Out-Null
        $oldFiles = @{}; $oldHashes = @{}
        $oldNames = if ([IO.File]::Exists((Join-Path $root 'job-contract.json'))) { $names } else { $legacyNames }
        foreach ($name in $oldNames) {
            Set-Context legacy_read $name
            $source = Join-Path $root $name
            if ((Get-Item -LiteralPath $source).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Invalid legacy source' }
            $oldFiles[$name] = [IO.File]::ReadAllBytes($source)
            $oldHashes[$name] = Hash-Bytes $oldFiles[$name]
            $saved = Join-Path $backup $name
            Set-Context legacy_backup $name hash_mismatch
            Write-Durable $saved $oldFiles[$name]
            if ((Get-FileHash -LiteralPath $saved -Algorithm SHA256).Hash -ine $oldHashes[$name]) { throw 'Backup mismatch' }
        }
        # Relocate the one legacy helper that otherwise reads prompts from the root.
        $comparison = 'hex-meeting-compare-granola.py'
        Set-Context legacy_read $comparison unsupported_root
        $text = $utf8.GetString($oldFiles[$comparison])
        $oldSelector = "SCRIPTS = Path.home() / '.config' / 'hex' / 'scripts'"
        $newSelector = 'SCRIPTS = Path(__file__).resolve().parent'
        if ($text.Contains($oldSelector)) {
            $oldFiles[$comparison] = $utf8.GetBytes($text.Replace($oldSelector, $newSelector))
            $oldHashes[$comparison] = Hash-Bytes $oldFiles[$comparison]
        } elseif (-not $text.Contains($newSelector)) { throw 'Unsupported legacy script root' }
        $current = New-Generation 'legacy' $oldFiles $oldHashes 'legacy' $oldNames
        Publish-Pointer $current $null
        $manifest = Verify-Generation $current
    }
    Set-Context entry_replace 'hex-meeting-watch.ps1'
    if ([IO.File]::Exists($entryPath) -and ((Get-Item -LiteralPath $entryPath).Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Invalid entry' }
    if (-not [IO.File]::Exists($entryPath) -or (Get-FileHash -LiteralPath $entryPath -Algorithm SHA256).Hash -ine $payload.entry_hash) {
        $backup = Join-Path (Join-Path $root '.pipeline-backups') ([guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $backup | Out-Null
        $temp = Join-Path $root ('.pipeline-entry-' + [guid]::NewGuid().ToString('N') + '.tmp')
        Write-Durable $temp $entryBytes
        if ((Get-FileHash -LiteralPath $temp -Algorithm SHA256).Hash -ine $payload.entry_hash) {
            $script:reason = 'hash_mismatch'; throw 'Entry hash mismatch'
        }
        if ([IO.File]::Exists($entryPath)) {
            [IO.File]::Replace($temp, $entryPath, (Join-Path $backup 'hex-meeting-watch.ps1'))
        } else { [IO.File]::Move($temp, $entryPath) }
    }
    $same = $manifest.version -ceq $payload.version
    foreach ($name in $names) { $same = $same -and $manifest.files.$name -ceq $hashes[$name] }
    if (-not $same) {
        $next = New-Generation $payload.version $files $hashes 'generation' $names
        # The only commit point: all generation files are sealed and immutable.
        Publish-Pointer $next $current
    }
} catch {
    $native = '-'
    for ($errorCause = $_.Exception; $errorCause; $errorCause = $errorCause.InnerException) {
        if ($errorCause -is [IO.FileNotFoundException] -or $errorCause -is [IO.DirectoryNotFoundException] -or
            $errorCause -is [Management.Automation.ItemNotFoundException]) { $reason = 'missing_file' }
        if ($errorCause -is [ComponentModel.Win32Exception]) { $native = $errorCause.NativeErrorCode; break }
        if (($errorCause -is [IO.IOException] -or $errorCause -is [UnauthorizedAccessException]) -and
            ($errorCause.HResult -shr 16) -eq -32761) { $native = $errorCause.HResult -band 65535; break }
    }
    if ($native -in @(2, 3)) { $reason = 'missing_file' }
    elseif ($native -ne '-') { $reason = 'io_error' }
    Write-Diagnostic $reason $native
    exit 1
} finally {
    if ($held) { $mutex.ReleaseMutex() }
    if ($mutex) { $mutex.Dispose() }
}
Write-Diagnostic 'complete'
