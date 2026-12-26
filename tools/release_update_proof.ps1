#Requires -Version 7.4
[CmdletBinding(DefaultParameterSetName = 'Source')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Test')][switch]$SelfTest,
    [Parameter(Mandatory, ParameterSetName = 'Package')][string]$PackageDirectory,
    [Parameter(Mandatory, ParameterSetName = 'Package')][string]$ExpectedTag,
    [Parameter(ParameterSetName = 'Source')]
    [Parameter(ParameterSetName = 'Package')]
    [string]$CpuRuntimeArchiveDirectory,
    [Parameter(ParameterSetName = 'Source')]
    [Parameter(ParameterSetName = 'Package')]
    [string]$FailureEvidenceDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$checksumError = 'The update checksum does not match. Try again.'
. (Join-Path $PSScriptRoot 'release_version.ps1')
. (Join-Path $PSScriptRoot 'install_recovery_check.ps1')

function Read-Json([string]$Path) {
    Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -AsHashtable -NoEnumerate
}

function Get-ProofEvidenceFile([string]$Root, [string]$RelativePath) {
    $item = Get-Item -LiteralPath $Root -Force
    foreach ($part in $RelativePath.Split('/')) {
        if ($item -isnot [IO.DirectoryInfo] -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return }
        $item = Get-Item -LiteralPath (Join-Path $item.FullName $part) -Force -ErrorAction SilentlyContinue
        if (-not $item) { return }
    }
    if ($item -is [IO.FileInfo] -and -not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { $item }
}

function Write-ProofFailure([string]$Stage, [string]$Root, [string]$ProfileSubdirectory, [string]$Destination) {
    Write-Host "Release update proof failed during $Stage."
    if (-not $Destination) { return }

    # Copy only known files from the synthetic profile before the fixture is deleted.
    $files = @{
        'install-hook-report.json' = 'install-hook-report.json'
        'update-report.json' = 'local/Sidenote/updates/update-report.json'
        'logs/velopack.log' = 'local/Sidenote/updates/logs/velopack.log'
        'logs/velopack.log.old' = 'local/Sidenote/updates/logs/velopack.log.old'
    }
    foreach ($entry in $files.GetEnumerator()) {
        try {
            $source = Get-ProofEvidenceFile $Root "$ProfileSubdirectory/$($entry.Value)"
            if ($source) {
                $target = Join-Path $Destination $entry.Key
                [void][IO.Directory]::CreateDirectory((Split-Path -Parent $target))
                Copy-Item -LiteralPath $source.FullName -Destination $target
            }
        } catch {
            Write-Warning "Could not save proof evidence $($entry.Key). $($_.Exception.Message)" -WarningAction Continue
        }
    }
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
        Write-Output "Verified SHA256SUMS for $name ($hash)."
    }
    if (-not $names.Count) { throw 'SHA256SUMS is empty.' }
    # Publishing uploads every file in the directory, so each one must be covered.
    $unlisted = @(Get-ChildItem -LiteralPath $Directory -Force | Where-Object { $_.Name -cne 'SHA256SUMS' -and -not $names.Contains($_.Name) })
    if ($unlisted.Count) { throw "Unlisted package file: $($unlisted[0].Name)." }
}

function Get-ProofPackage([string]$Feed, [string]$Tag) {
    . (Join-Path $PSScriptRoot 'release_ci.ps1') -LoadHelpers
    $full = @(Get-ChildItem -LiteralPath $Feed -File -Filter '*-full.nupkg')
    if ($full.Count -ne 1 -or $full[0].Name -cnotmatch
        '\Asidenote-(\d+\.\d+\.\d+(?:-dev\.(?:0|[1-9]\d*)(?:\.main\.[1-9]\d*)?)?)-(stable|dev|latest)-full\.nupkg\z') {
        throw 'Expected one versioned Sidenote full package.'
    }
    $version, $channel = $Matches[1], $Matches[2]
    $expectedChannel = if ($version.Contains('.main.')) { 'latest' } elseif ($version.Contains('-dev.')) { 'dev' } else { 'stable' }
    if ($channel -cne $expectedChannel -or ($Tag -and $Tag -cne "v$version")) {
        throw 'The package version or channel does not match the release.'
    }
    [void](Get-ReleaseAssets $Feed $version $channel)
    return @{ Version = $version; Channel = $channel; Full = $full[0] }
}

function Assert-PackageExecutable($Fixture, $Release) {
    $archive = [IO.Compression.ZipFile]::OpenRead($Release.Full.FullName)
    try {
        $entry = @($archive.Entries | Where-Object FullName -CMatch '\Alib/[^/]+/sidenote\.exe\z')
        if ($entry.Count -ne 1) { throw 'Expected one Sidenote executable in the full package.' }
        $worker = @($archive.Entries | Where-Object FullName -CMatch '\Alib/[^/]+/sidenote-asr\.exe\z')
        if ($worker.Count -ne 1) { throw 'Expected one sidenote-asr.exe worker in the full package.' }
        $stream = $entry[0].Open()
        try { $hash = (Get-FileHash -InputStream $stream).Hash }
        finally { $stream.Dispose() }
    } finally { $archive.Dispose() }
    if ((Get-FileHash -LiteralPath $Fixture.Exe).Hash -ine $hash) {
        throw 'The installed executable does not match the verified full package.'
    }
    Write-Output "Installed executable matches $($Release.Full.Name) ($hash)."
}

function New-ProofFixture([string]$Root, [string]$Source, [string]$Feed = (Join-Path $Root 'feed')) {
    $proofProfile = Join-Path $Root 'profile'
    $install = Join-Path $Root 'install'
    $local = Join-Path $proofProfile 'local'
    $scripts = Join-Path $proofProfile '.config/hex/scripts'
    $state = Join-Path $Root 'state'
    $meetings = Join-Path $Root 'meetings'
    $peers = Join-Path $Root 'peers'
    $environment = @{
        USERPROFILE = $proofProfile
        APPDATA = Join-Path $proofProfile 'roaming'
        LOCALAPPDATA = $local
        SIDENOTE_DATA_DIR = $state
        SIDENOTE_HEX_DIR = $meetings
        SIDENOTE_PEERS_DIR = Join-Path $Root 'hook-peers'
        SIDENOTE_UPDATE_FEED = $feed
        SIDENOTE_LISTENER_TASK = "Sidenote updates proof $([guid]::NewGuid().ToString('N'))"
    }
    foreach ($setting in @('HEX_MEETING_PROJECT', 'HEX_MEETING_PROJECT_PATTERN', 'HEX_MEETING_PROJECT_CONTEXT_PATTERN',
        'HEX_MEETING_KB_REPO', 'HEX_MEETING_OWNER_NAME', 'HEX_MEETING_COMPANY_NAME',
        'HEX_MEETING_PRODUCT_NAME', 'HEX_TE_ASR_MODEL')) {
        $environment[$setting] = 'fixture'
    }
    $sentinels = @{}
    foreach ($directory in @($state, $meetings, $peers)) {
        [void][IO.Directory]::CreateDirectory($directory)
        $path = Join-Path $directory 'fixture.txt'
        Set-Content -LiteralPath $path -Value 'Synthetic release update fixture.' -NoNewline
        $sentinels[$path] = (Get-FileHash -LiteralPath $path).Hash
    }
    foreach ($directory in @($scripts, $local, $environment.APPDATA, $environment.SIDENOTE_PEERS_DIR)) {
        [void][IO.Directory]::CreateDirectory($directory)
    }
    Get-ChildItem -LiteralPath (Join-Path $Source 'scripts/meeting-pipeline') -File |
        Where-Object Name -NotLike 'test_*' | Copy-Item -Destination $scripts
    return @{
        Install = $install; Exe = Join-Path $install 'current/sidenote.exe'; Feed = $feed
        Env = $environment; Task = $environment.SIDENOTE_LISTENER_TASK; Peers = $peers
        Updates = Join-Path $local 'Sidenote/updates'; Scripts = $scripts; Sentinels = $sentinels
    }
}

function Invoke-ProofProcess($Fixture, [string]$Exe, [string[]]$Arguments, [switch]$Capture, [int]$TimeoutMs = 120000) {
    $start = [Diagnostics.ProcessStartInfo]::new($Exe)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.WorkingDirectory = Split-Path -Parent $Exe
    $start.RedirectStandardOutput = $Capture.IsPresent
    $start.RedirectStandardError = $Capture.IsPresent
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    foreach ($entry in $Fixture.Env.GetEnumerator()) { $start.Environment[$entry.Key] = $entry.Value }
    $process = [Diagnostics.Process]::Start($start)
    try {
        if ($Capture) {
            $stdout = $process.StandardOutput.ReadToEndAsync()
            $stderr = $process.StandardError.ReadToEndAsync()
        }
        if (-not $process.WaitForExit($TimeoutMs)) {
            $process.Kill($true)
            $process.WaitForExit()
            throw "Timed out running $([IO.Path]::GetFileName($Exe))."
        }
        if ($Capture -and $process.ExitCode -ne 0) {
            Write-Host "$($Arguments[0]) exited with code $($process.ExitCode)."
            Write-Host ($stdout.GetAwaiter().GetResult())
            Write-Host ($stderr.GetAwaiter().GetResult())
        }
        $process.ExitCode
    } finally { $process.Dispose() }
}

function Invoke-UpdateCommand($Fixture, [string]$Command) {
    $capture = $Command -in @('--update-window-start', '--update-status')
    Invoke-ProofProcess $Fixture $Fixture.Exe @($Command, '--peers-dir', $Fixture.Peers) -Capture:$capture
}

function Assert-Report($Fixture, $Report, [string]$Version) {
    if ($Report.installed -ne $true) { throw 'Unexpected update report field: installed.' }
    if ($Report.current_version -cne $Version) { throw 'Unexpected update report field: current_version.' }
    # Rust preserves the slash in Sidenote/updates. Join-Path uses the native separator.
    $updateDir = ([string]$Report.update_dir).Replace([IO.Path]::AltDirectorySeparatorChar, [IO.Path]::DirectorySeparatorChar)
    if ($updateDir -ine $Fixture.Updates) { throw 'Unexpected update report field: update_dir.' }
    if ($Report.data_dir -ine $Fixture.Env.SIDENOTE_DATA_DIR) { throw 'Unexpected update report field: data_dir.' }
    if ($Report.peers_dir -ine $Fixture.Peers) { throw 'Unexpected update report field: peers_dir.' }
    if ($Report.feed -ine $Fixture.Feed) { throw 'Unexpected update report field: feed.' }
    if ($Report.listener_task -cne $Fixture.Task) { throw 'Unexpected update report field: listener_task.' }
}

function Assert-ChecksumRefusal([int]$ExitCode, $Status) {
    if ($ExitCode -ne 1 -or $Status.phase -cne 'Error' -or $Status.error -cne $checksumError) {
        throw 'Apply did not report the expected checksum refusal.'
    }
}

function Get-Listener($Fixture) {
    $listeners = @(Get-CimInstance Win32_Process -Filter "Name = 'sidenote.exe'" | Where-Object {
        $_.ExecutablePath -ieq $Fixture.Exe -and $_.CommandLine -match '(?:^|\s)--listen(?:\s|$)'
    })
    if ($listeners.Count -gt 1) { throw 'More than one isolated listener is running.' }
    $listeners
}

function Wait-Proof([scriptblock]$Probe, [string]$Failure) {
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        $result = & $Probe
        if ($result) { return $result }
        Start-Sleep -Milliseconds 250
    } while ($deadline.Elapsed.TotalSeconds -lt 90)
    throw $Failure
}

function Assert-RecoveryState([string]$Updates, [string]$Version, [switch]$Canonical) {
    if (Test-Path -LiteralPath (Join-Path $Updates 'update-listener.stop')) { throw 'Unexpected marker: update-listener.stop.' }
    if ($Canonical) {
        Assert-CanonicalInstallState $Updates $Version
        return
    }
    foreach ($marker in @('update-listener.resume', 'pipeline-install.pending')) {
        if (Test-Path -LiteralPath (Join-Path $Updates $marker)) { throw "Unexpected marker: $marker." }
    }
    if ([IO.File]::ReadAllText((Join-Path $Updates 'install-hook.complete')) -cne $Version) {
        throw "Install hook did not complete for $Version."
    }
}

function Assert-SlowListenerHandoff($Fixture, [string]$Version) {
    # NTFS delays a conflicting open until the batch oplock is released.
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Threading;
using Microsoft.Win32.SafeHandles;

public sealed class ProofListenerOplock : IDisposable {
    const uint RequestBatchOplock = 0x90008;
    const int IoPending = 997;
    readonly ManualResetEvent signal = new ManualResetEvent(false);
    SafeFileHandle file;
    IntPtr request;
    bool pending;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, ExactSpelling = true)]
    static extern SafeFileHandle CreateFileW(string path, uint access, uint share, IntPtr security,
        uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool DeviceIoControl(SafeFileHandle file, uint code, IntPtr input, uint inputSize,
        IntPtr output, uint outputSize, IntPtr bytesReturned, IntPtr overlapped);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CancelIoEx(SafeFileHandle file, IntPtr overlapped);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetOverlappedResult(SafeFileHandle file, IntPtr overlapped, out uint bytes, bool wait);

    public ProofListenerOplock(string path) {
        try {
            const uint GenericRead = 0x80000000, ShareAll = 7, OpenExisting = 3, Overlapped = 0x40000000;
            file = CreateFileW(path, GenericRead, ShareAll, IntPtr.Zero, OpenExisting, Overlapped, IntPtr.Zero);
            if (file.IsInvalid) throw new Win32Exception();
            request = Marshal.AllocHGlobal(Marshal.SizeOf<NativeOverlapped>());
            Marshal.StructureToPtr(new NativeOverlapped { EventHandle = signal.SafeWaitHandle.DangerousGetHandle() },
                request, false);
            bool completed = DeviceIoControl(file, RequestBatchOplock, IntPtr.Zero, 0, IntPtr.Zero, 0,
                IntPtr.Zero, request);
            if (completed) throw new InvalidOperationException("The batch oplock was not held.");
            if (Marshal.GetLastWin32Error() != IoPending) throw new Win32Exception();
            pending = true;
        } catch {
            Dispose();
            throw;
        }
    }

    public bool Broken {
        get {
            if (!signal.WaitOne(0)) return false;
            uint bytes;
            if (!GetOverlappedResult(file, request, out bytes, false)) throw new Win32Exception();
            return true;
        }
    }

    public void Dispose() {
        if (pending && !signal.WaitOne(0)) {
            // Drain the request before freeing the OVERLAPPED buffer.
            CancelIoEx(file, request);
            uint bytes;
            GetOverlappedResult(file, request, out bytes, true);
        }
        if (file != null) file.Dispose();
        Marshal.FreeHGlobal(request);
        signal.Dispose();
    }
}
'@
    $stop = Join-Path $Fixture.Updates 'update-listener.stop'
    $marker = @{ pid = $PID; created = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() }
    [IO.File]::WriteAllText("$stop.tmp", ($marker | ConvertTo-Json -Compress))
    [IO.File]::Move("$stop.tmp", $stop)
    [void](Wait-Proof { -not (Get-Listener $Fixture) } 'The isolated listener did not stop before the slow-start proof.')

    $gate = [ProofListenerOplock]::new((Join-Path $Fixture.Updates 'update-listener.lock'))
    try {
        if ((Invoke-ProofProcess $Fixture $Fixture.Exe @('--veloapp-updated', $Version) -Capture -TimeoutMs 15000) -ne 0) {
            throw 'The fast hook failed while the listener was stopped.'
        }
        # The hook leaves the start to the restarted app; the task's own retry can start it first.
        Start-ScheduledTask -TaskPath '\' -TaskName $Fixture.Task
        $starting = Wait-Proof {
            if ($gate.Broken) { Get-Listener $Fixture }
        } 'The scheduled listener did not attempt to open its instance lock.'
        Start-Sleep -Seconds 16
        $held = Get-Listener $Fixture
        if (-not $held -or $held.ProcessId -ne $starting.ProcessId) { throw 'The delayed listener exited.' }
        if (-not (Test-Path -LiteralPath (Join-Path $Fixture.Updates 'update-listener.resume') -PathType Leaf) -or
            (Test-Path -LiteralPath (Join-Path $Fixture.Updates 'install-hook.complete'))) {
            throw 'The fast hook did not leave listener recovery pending.'
        }
    } finally { $gate.Dispose() }

    if ((Invoke-UpdateCommand $Fixture '--update-window-start') -ne 0) { throw 'Slow listener startup recovery failed.' }
    $report = Read-Json (Join-Path $Fixture.Updates 'update-report.json')
    Assert-Report $Fixture $report $Version
    Assert-UpdatedStatus $report.status
    Assert-RecoveryState $Fixture.Updates $Version
    $ready = Get-Listener $Fixture
    if (-not $ready -or $ready.ProcessId -ne $starting.ProcessId) { throw 'The delayed listener did not stay running.' }
    Write-Output 'Verified the fast hook left listener recovery pending, a real listener waited over 15 seconds, then startup cleared recovery.'
}

function Assert-Fixture($Fixture, [string]$Version) {
    foreach ($entry in $Fixture.Sentinels.GetEnumerator()) {
        if ((Get-FileHash -LiteralPath $entry.Key).Hash -ne $entry.Value) { throw 'Synthetic fixture content changed.' }
    }
    Assert-RecoveryState $Fixture.Updates $Version
    $pointer = Read-Json (Join-Path $Fixture.Scripts '.pipeline-current.json')
    $manifestPath = Join-Path $Fixture.Scripts ".pipeline-generations/$($pointer.current.generation)/.generation.json"
    if ((Get-FileHash -LiteralPath $manifestPath).Hash -ine $pointer.current.manifest_sha256 -or
        (Read-Json $manifestPath).version -cne $Version) {
        throw "The isolated pipeline did not publish a sealed generation for $Version."
    }
    $pointer
}

function Get-ProofHookExitCode([string[]]$Log, [string]$Hook) {
    $matchingHook = $false
    $exitCode = 'unavailable'
    foreach ($line in $Log) {
        if ($line -match '\bRunning --veloapp-\w+ hook\.\.\.$') {
            $matchingHook = $line.EndsWith("Running $Hook hook...")
            if ($matchingHook) { $exitCode = 'unavailable' }
        }
        if ($matchingHook -and $line -match '\bHook exited with non-zero exit code: (-?\d+)$') {
            $exitCode = $Matches[1]
            $matchingHook = $false
        }
        if ($matchingHook -and $line -match '\bHook executed successfully \(took .+\)$') {
            $exitCode = '0'
            $matchingHook = $false
        }
    }
    return $exitCode
}

function Write-ProofUpdaterHookExitCode([string]$Root) {
    try {
        $log = Get-ProofEvidenceFile $Root 'install/velopack.log'
        $lines = @(if ($log) {
            Select-String -LiteralPath $log.FullName -Pattern ' hook\.\.\.$|\bHook ' | ForEach-Object { $_.Line }
        })
        Write-Host "Updater --veloapp-updated hook exit code: $(Get-ProofHookExitCode $lines '--veloapp-updated')."
    } catch {
        Write-Warning "Could not read the updater hook exit code. $($_.Exception.Message)" -WarningAction Continue
    }
}

function Save-ProofInstallHookReport($Fixture) {
    try {
        $report = Get-ProofEvidenceFile $Fixture.Env.USERPROFILE 'local/Sidenote/updates/update-report.json'
        if ($report) {
            Copy-Item -LiteralPath $report.FullName -Destination (Join-Path $Fixture.Env.USERPROFILE 'install-hook-report.json')
        }
    } catch {
        Write-Warning "Could not save the install hook report. $($_.Exception.Message)" -WarningAction Continue
    }
}

function Install-ProofFixture($Fixture, [string]$SetupFeed, [string]$Version) {
    if ((Test-Path -LiteralPath $Fixture.Install) -or (Test-Path -LiteralPath $Fixture.Updates)) {
        throw 'The isolated install is not clean.'
    }
    if (Get-CimInstance Win32_Process -Filter "Name = 'hex.exe' OR Name = 'hex.com' OR Name = 'sidenote.exe' OR Name = 'hex-meetings.exe'") {
        throw 'The runner already has a Hex or Sidenote process.'
    }
    [void](Get-ScheduledTask -TaskPath '\')
    $setupLog = $Fixture.Install + '-setup.log'
    $installer = Join-Path $PSScriptRoot 'install_release.ps1'
    $setupExit = Invoke-ProofProcess $Fixture (Join-Path $PSHOME 'pwsh.exe') -Capture -Arguments @(
        '-NoProfile', '-File', $installer, '-Feed', $SetupFeed, '-Version', $Version, '-Log', $setupLog,
        '-ProofInstallDirectory', $Fixture.Install)
    $setupLines = @(if (Test-Path -LiteralPath $setupLog) {
        Select-String -LiteralPath $setupLog -Pattern 'hook| WARN | ERROR ' | ForEach-Object { $_.Line }
    })
    $setupLines | ForEach-Object { Write-Host $_ }
    Write-Host "Setup --veloapp-install hook exit code: $(Get-ProofHookExitCode $setupLines '--veloapp-install')."
    if ($setupExit -ne 0) { throw "Setup exited with code $setupExit." }
    $reportPath = Join-Path $Fixture.Updates 'update-report.json'
    if (Test-Path -LiteralPath $reportPath) {
        $hookStatus = (Read-Json $reportPath).status
        Write-Host "Setup hook reported $($hookStatus.phase). $($hookStatus.error)"
        # Normal startup rewrites update-report.json.
        Save-ProofInstallHookReport $Fixture
    }
    # Setup runs the fast hook, then stops app processes. Let normal startup reconcile its listener.
    if ((Invoke-UpdateCommand $Fixture '--update-window-start') -ne 0) { throw 'Clean install startup failed.' }
    $listener = Wait-Proof { Get-Listener $Fixture } 'The clean installation did not start its isolated listener.'
    if ((Invoke-UpdateCommand $Fixture '--update-status') -ne 0) { throw 'Clean install status failed.' }
    Assert-Report $Fixture (Read-Json $reportPath) $Version
    $initialPointer = Assert-Fixture $Fixture $Version
    Write-Host "Verified the clean $Version install, listener and pipeline."

    return @{ Listener = $listener; Pointer = $initialPointer }
}

function Assert-UpdatedStatus($Status) {
    if ($Status.phase -cne 'Idle' -or $null -ne $Status.error) {
        throw "Updated app reported phase '$($Status.phase)'. $($Status.error)"
    }
}

function Assert-PersistedChecksumRefusal($Fixture, [string]$ReportPath, [int]$ApplyExitCode) {
    Assert-ChecksumRefusal $ApplyExitCode (Read-Json (Join-Path $Fixture.Updates 'updates.json'))
    Assert-ChecksumRefusal $ApplyExitCode (Read-Json $ReportPath).status
    $exitCode = Invoke-UpdateCommand $Fixture '--update-status'
    Assert-ChecksumRefusal $exitCode (Read-Json $ReportPath).status
}

function Assert-RecoveryRefused([scriptblock]$Probe, [string]$Expected) {
    try { & $Probe }
    catch {
        if ($_.Exception.Message -cne $Expected) { throw }
        return
    }
    throw "Recovery proof accepted invalid evidence. Expected: $Expected"
}

function Test-RecoveryState([string]$Root) {
    $updates = [IO.Directory]::CreateDirectory((Join-Path $Root 'recovery')).FullName
    $version = '0.1.0'
    $receipt = Join-Path $updates 'install-hook.complete'
    [IO.File]::WriteAllText($receipt, $version)
    Assert-RecoveryState $updates $version
    Assert-RecoveryRefused { Assert-RecoveryState $updates '0.1.1' } 'Install hook did not complete for 0.1.1.'
    Assert-RecoveryRefused { Assert-RecoveryState $updates $version -Canonical } 'Unexpected marker: install-hook.complete.'
    [IO.File]::Delete($receipt)

    if ((Get-InstallRecoveryEvidence $updates $version) -cne 'legacy pipeline marker absent') {
        throw 'Install check did not accept the legacy clean state.'
    }
    $pending = Join-Path $updates 'pipeline-install.pending'
    [IO.File]::WriteAllText($pending, $version)
    Assert-RecoveryRefused { Get-InstallRecoveryEvidence $updates $version } 'Legacy pipeline install is pending.'
    [IO.File]::Delete($pending)

    $record = Join-Path $updates 'install-state.json'
    $unreadable = 'Install state is missing or unreadable.'
    $incomplete = "Install state did not complete for $version."
    Assert-RecoveryRefused { Assert-RecoveryState $updates $version -Canonical } $unreadable
    [IO.File]::WriteAllText($record, '{')
    Assert-RecoveryRefused { Assert-RecoveryState $updates $version -Canonical } $unreadable
    Assert-RecoveryRefused { Get-InstallRecoveryEvidence $updates $version } $unreadable
    [IO.File]::WriteAllText($record, '{schema_version:1}')
    Assert-RecoveryRefused { Assert-RecoveryState $updates $version -Canonical } $unreadable
    $state = @{ schema_version = 1; app_version = $version; listener_work = 'Complete'; pipeline_work = 'Complete' }
    foreach ($case in @(
        @('schema_version', 2), @('schema_version', '1'), @('app_version', '0.1.1'),
        @('listener_work', 'Pending'), @('pipeline_work', 'Pending'), @('pipeline_work', 'Unknown'),
        @('pipeline_work', @('Complete')), @('listener_work', @('Complete'))
    )) {
        $invalid = $state.Clone()
        $invalid[$case[0]] = $case[1]
        $invalid | ConvertTo-Json -Compress | Set-Content -LiteralPath $record
        Assert-RecoveryRefused { Assert-RecoveryState $updates $version -Canonical } $incomplete
        Assert-RecoveryRefused { Get-InstallRecoveryEvidence $updates $version } $incomplete
    }
    $duplicate = 'Install state contains a duplicate required field.'
    foreach ($case in @(
        @('Duplicate pipeline field', '{"schema_version":1,"app_version":"0.1.0","listener_work":"Complete","pipeline_work":"Pending","pipeline_work":"Complete"}', $duplicate),
        @('Duplicate listener field', '{"schema_version":1,"app_version":"0.1.0","listener_work":"Pending","listener_work":"Complete","pipeline_work":"Complete"}', $duplicate),
        @('Case-only duplicate', '{"schema_version":1,"app_version":"0.1.0","listener_work":"Complete","Pipeline_Work":"Pending","pipeline_work":"Complete"}', $duplicate),
        @('Escaped duplicate', '{"schema_version":1,"app_version":"0.1.0","listener_work":"Complete","pipeline_\u0077ork":"Pending","pipeline_work":"Complete"}', $duplicate),
        @('Null required field', '{"schema_version":1,"app_version":"0.1.0","listener_work":"Complete","pipeline_work":null}', $incomplete),
        @('Missing required field', '{"schema_version":1,"app_version":"0.1.0","listener_work":"Complete"}', $incomplete)
    )) {
        [IO.File]::WriteAllText($record, $case[1])
        try {
            Assert-RecoveryRefused { Assert-RecoveryState $updates $version -Canonical } $case[2]
            Assert-RecoveryRefused { Get-InstallRecoveryEvidence $updates $version } $case[2]
        } catch { throw "$($case[0]): $($_.Exception.Message)" }
    }
    [IO.File]::WriteAllText($record, '{"schema_version":1,"app_version":"0.1.0","listener_work":"Complete","pipeline_work":"Complete","note":"{\"pipeline_work\":\"Pending\"}","metadata":{"listener_work":"Pending"}}')
    Assert-RecoveryState $updates $version -Canonical

    foreach ($outcome in @('Complete', 'NotConfigured')) {
        $state.pipeline_work = $outcome
        $state | ConvertTo-Json -Compress | Set-Content -LiteralPath $record
        Assert-RecoveryState $updates $version -Canonical
        if ((Get-InstallRecoveryEvidence $updates $version) -cne 'canonical record complete') {
            throw 'Install check did not accept a complete canonical record.'
        }
    }
    foreach ($marker in @('install-hook.complete', 'update-listener.resume', 'pipeline-install.pending', 'update-listener.stop')) {
        $path = Join-Path $updates $marker
        [IO.File]::WriteAllText($path, 'synthetic')
        Assert-RecoveryRefused { Assert-RecoveryState $updates $version -Canonical } "Unexpected marker: $marker."
        [IO.File]::Delete($path)
    }
    Write-Output 'Legacy and canonical recovery proof self-test passed.'
}

function Test-ProofFailureEvidence([string]$Root, $Fixture) {
    $stage = 'exact-package clean install'
    $destination = Join-Path $Root 'failure-evidence'
    $message = Write-ProofFailure $stage $Root 'profile' $destination 6>&1
    if ("$message" -cne "Release update proof failed during $stage." -or (Test-Path -LiteralPath $destination)) {
        throw 'The failure reporter did not handle a missing update directory.'
    }

    [void][IO.Directory]::CreateDirectory((Join-Path $Fixture.Updates 'logs'))
    $liveEvidence = @('update-report.json', 'logs/velopack.log', 'logs/velopack.log.old')
    $report = Join-Path $Fixture.Updates 'update-report.json'
    [IO.File]::WriteAllText($report, 'synthetic install-hook-report.json')
    Save-ProofInstallHookReport $Fixture
    foreach ($name in $liveEvidence + @('logs/velopack.log.lock', 'updates.json')) {
        [IO.File]::WriteAllText((Join-Path $Fixture.Updates $name), "synthetic $name")
    }
    Write-ProofFailure $stage $Root 'profile' $destination 6>$null
    $expected = @('install-hook-report.json') + $liveEvidence
    $actual = @(Get-ChildItem -LiteralPath $destination -File -Recurse)
    if ($actual.Count -ne $expected.Count) { throw 'The proof copied unexpected failure evidence.' }
    foreach ($name in $expected) {
        if ([IO.File]::ReadAllText((Join-Path $destination $name)) -cne "synthetic $name") {
            throw "The proof did not preserve failure evidence $name."
        }
    }

    if ($IsWindows) {
        $outside = [IO.Directory]::CreateDirectory((Join-Path $Root 'outside-profile')).FullName
        [IO.File]::WriteAllText((Join-Path $outside 'update-report.json'), 'outside profile')
        $linked = Join-Path $Root 'linked-profile'
        [void](New-Item -ItemType Junction -Path $linked -Target $outside)
        try {
            if (Get-ProofEvidenceFile $Root 'linked-profile/update-report.json') {
                throw 'The failure reporter followed a junction outside the proof profile.'
            }
        } finally { [IO.Directory]::Delete($linked) }
    }

    $installHook = '[setup:1152] [06:11:26] [INFO] Running --veloapp-install hook...'
    $updatedHook = '[update:1152] [06:12:00] [INFO] Running --veloapp-updated hook...'
    $hookFailure = '[setup:1152] [06:11:36] [WARN] Hook exited with non-zero exit code: 1'
    $hookSuccess = '[setup:1152] [06:11:35] [INFO] Hook executed successfully (took 9088.201ms)'
    if ((Get-ProofHookExitCode @($installHook, $hookFailure) '--veloapp-install') -cne '1' -or
        (Get-ProofHookExitCode @($installHook, $hookSuccess) '--veloapp-install') -cne '0' -or
        (Get-ProofHookExitCode @($installHook, $hookFailure, $updatedHook) '--veloapp-updated') -cne 'unavailable') {
        throw 'The failure reporter misidentified a hook exit code.'
    }
    [void][IO.Directory]::CreateDirectory($Fixture.Install)
    [IO.File]::WriteAllLines((Join-Path $Fixture.Install 'velopack.log'), @(
        $updatedHook, '[update:1152] [06:12:11] [WARN] Hook exited with non-zero exit code: 1'
    ))
    if ("$(Write-ProofUpdaterHookExitCode $Root 6>&1)" -cne 'Updater --veloapp-updated hook exit code: 1.') {
        throw 'The failure reporter did not print the updater hook exit code.'
    }
    Write-Output 'Release proof failure evidence self-test passed.'
}

function Invoke-SelfTest([string]$Root, [string]$Source) {
    Test-RecoveryState $Root
    $fixture = New-ProofFixture $Root $Source
    if ((Test-Path -LiteralPath $fixture.Install) -or (Test-Path -LiteralPath $fixture.Updates) -or
        (Test-Path -LiteralPath $fixture.Feed) -or $fixture.Env.SIDENOTE_PEERS_DIR -eq $fixture.Peers -or
        $fixture.Sentinels.Count -ne 3 -or
        -not (Test-Path -LiteralPath (Join-Path $fixture.Scripts 'hex-meeting-watch.ps1') -PathType Leaf)) {
        throw 'Fixture setup must leave a clean install and seed isolated paths.'
    }
    $report = @{
        installed = $true; current_version = '0.1.0'; update_dir = [IO.Path]::Combine($fixture.Env.LOCALAPPDATA, 'Sidenote/updates')
        data_dir = $fixture.Env.SIDENOTE_DATA_DIR; peers_dir = $fixture.Peers; feed = $fixture.Feed; listener_task = $fixture.Task
    }
    Assert-Report $fixture $report '0.1.0'
    $report.update_dir = Join-Path $fixture.Env.LOCALAPPDATA 'Sidenote/wrong'
    $rejected = $false
    try { Assert-Report $fixture $report '0.1.0' }
    catch {
        if ($_.Exception.Message -cne 'Unexpected update report field: update_dir.') { throw }
        $rejected = $true
    }
    if (-not $rejected) { throw 'Report assertion accepted a different update directory.' }
    $manifest = @('[package]', 'name = "sidenote"', 'default-run = "sidenote"', 'version = "0.0.1"', '') -join [char]10
    $sidenoteEntry = @('[[package]]', 'name = "sidenote"', 'version = "0.0.1"', '') -join [Environment]::NewLine
    $otherEntry = @('[[package]]', 'name = "other"', 'version = "0.0.1"', '', '') -join [Environment]::NewLine
    [IO.File]::WriteAllText((Join-Path $Root 'Cargo.toml'), $manifest)
    [IO.File]::WriteAllText((Join-Path $Root 'Cargo.lock'), $otherEntry + $sidenoteEntry)
    Set-SourceVersion $Root '0.0.2'
    $expectedLock = $otherEntry + $sidenoteEntry.Replace('0.0.1', '0.0.2')
    if ([IO.File]::ReadAllText((Join-Path $Root 'Cargo.toml')) -cne $manifest.Replace('0.0.1', '0.0.2') -or
        [IO.File]::ReadAllText((Join-Path $Root 'Cargo.lock')) -cne $expectedLock) {
        throw 'Version substitution changed more than the Sidenote version.'
    }
    Assert-ChecksumRefusal 1 @{ phase = 'Error'; error = $checksumError }
    Assert-UpdatedStatus @{ phase = 'Idle'; error = $null }
    $unexpected = 'Synthetic listener refusal.'
    try { Assert-UpdatedStatus @{ phase = 'Error'; error = $unexpected }; throw 'Expected an update error.' }
    catch { if ($_.Exception.Message -cne "Updated app reported phase 'Error'. $unexpected") { throw } }
    foreach ($case in @(@(0, $checksumError), @(1, 'A different failure.'))) {
        try { Assert-ChecksumRefusal $case[0] @{ phase = 'Error'; error = $case[1] } }
        catch {
            if ($_.Exception.Message -cne 'Apply did not report the expected checksum refusal.') { throw }
            continue
        }
        throw 'Refusal assertion accepted a success or an unrelated failure.'
    }
    $packages = Join-Path $Root 'packages'
    [void][IO.Directory]::CreateDirectory($packages)
    $file = Join-Path $packages 'sidenote-dev-Setup.exe'
    [IO.File]::WriteAllText($file, 'Synthetic bytes')
    $sum = Join-Path $packages 'SHA256SUMS'
    $entry = "$((Get-FileHash -LiteralPath $file).Hash)  sidenote-dev-Setup.exe"
    [IO.File]::WriteAllText($sum, $entry)
    Copy-VerifiedPackageFiles $packages (Join-Path $Root 'verified') | Out-Null
    foreach ($case in @(
        @{ Entry = $entry.Replace('sidenote-dev-Setup.exe', '../sidenote-dev-Setup.exe'); Error = 'Invalid SHA256SUMS entry.' }
        @{ Entry = "$('0' * 64)  sidenote-dev-Setup.exe"; Error = 'SHA256SUMS mismatch: sidenote-dev-Setup.exe.' }
        @{ Entry = $entry; Stray = $true; Error = 'Unlisted package file: stray.txt.' }
    )) {
        [IO.File]::WriteAllText($sum, $case.Entry)
        if ($case['Stray']) { [IO.File]::WriteAllText((Join-Path $packages 'stray.txt'), 'Unlisted bytes') }
        $rejected = $false
        try { Copy-VerifiedPackageFiles $packages (Join-Path $Root 'verified') | Out-Null }
        catch {
            if ($_.Exception.Message -cne $case.Error) { throw }
            $rejected = $true
        }
        if (-not $rejected) { throw 'Package checksum verification accepted invalid input.' }
    }
    Write-Output 'Release update fixture, report and refusal self-test passed.'
    Write-Output 'Release package checksum self-test passed.'
    Test-ProofFailureEvidence $Root $fixture
}

function Remove-ProofFixture($Fixture) {
    if (Get-ScheduledTask -TaskPath '\' -TaskName $Fixture.Task -ErrorAction SilentlyContinue) {
        Unregister-ScheduledTask -TaskPath '\' -TaskName $Fixture.Task -Confirm:$false
    }
    $processes = @(Get-Process -Name sidenote,Update -ErrorAction SilentlyContinue | Where-Object {
        $_.Path -and $_.Path.StartsWith($Fixture.Install + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)
    })
    $processes | Stop-Process -Force
    $processes | Wait-Process -Timeout 10
}

if (-not $SelfTest -and (-not $IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted')) {
    throw 'Run the install proof only on a GitHub-hosted Windows runner.'
}
$root = [IO.Directory]::CreateTempSubdirectory('sidenote-update-proof-')
$repo = Split-Path -Parent $PSScriptRoot
$fixture = $null
$profileSubdirectory = 'profile'
$stage = 'self-test'
$failed = $false
$applyStarted = $null
try {
    if ($SelfTest) { Invoke-SelfTest $root.FullName $repo; return }

    $stage = 'package verification'
    $n = '0.1.0'
    $next = '0.1.1'
    $channel = 'stable'
    $release = $null
    $feed = Join-Path $root.FullName 'feed'
    if ($PackageDirectory) {
        Copy-VerifiedPackageFiles $PackageDirectory $feed
        $release = Get-ProofPackage $feed $ExpectedTag
        $next = $release.Version
        $channel = $release.Channel
        # Velopack needs a version core of at least 0.0.1; prereleases of 0.0.1 are accepted.
        $n = switch ($channel) {
            'dev' { '0.0.1-dev.0' }
            'latest' { $next -creplace '\.main\.[0-9]+$', '.main.0' }
            'stable' { '0.0.1' }
        }
        if ([System.Management.Automation.SemanticVersion]$next -le [System.Management.Automation.SemanticVersion]$n) {
            throw "The release needs to be newer than the synthetic baseline $n."
        }
    }
    $stage = 'proof source export'
    $source = Join-Path $root.FullName 'source'
    $archive = Join-Path $root.FullName 'source.tar'
    [void][IO.Directory]::CreateDirectory($source)
    & git -C $repo archive "--output=$archive" HEAD
    if ($LASTEXITCODE) { throw 'Could not export the source for the proof builds.' }
    & tar.exe -xf $archive -C $source
    if ($LASTEXITCODE) { throw 'Could not extract the source for the proof builds.' }
    if ($release) {
        $stage = 'exact-package clean install'
        $profileSubdirectory = 'clean/profile'
        $fixture = New-ProofFixture (Join-Path $root.FullName 'clean') $source $feed
        [void](Install-ProofFixture $fixture $feed $next)
        $stage = 'exact-package executable verification'
        Assert-PackageExecutable $fixture $release
        if ($channel -ceq 'latest') {
            $stage = 'clean install Latest feed check'
            $checkExit = Invoke-UpdateCommand $fixture '--update-check'
            $report = Read-Json (Join-Path $fixture.Updates 'update-report.json')
            Assert-Report $fixture $report $next
            if ($checkExit -ne 0 -or $report.status.channel -cne 'latest' -or $report.status.phase -cne 'Idle') {
                throw 'The clean install did not successfully check its Latest feed.'
            }
            Write-Output 'The clean install selected and checked the Latest feed.'
        }
        $stage = 'exact-package fixture cleanup'
        Remove-ProofFixture $fixture
        $fixture = $null
    }

    $stage = 'update proof package build'
    $profileSubdirectory = 'profile'
    $fixture = New-ProofFixture $root.FullName $source $feed
    $baselineSetup = Join-Path $root.FullName 'baseline-setup'
    [void][IO.Directory]::CreateDirectory($baselineSetup)
    $buildFeed = if ($release) { Join-Path $root.FullName 'baseline-feed' } else { $feed }
    $feedSetup = Join-Path $buildFeed "sidenote-$channel-Setup.exe"
    $versions = if ($release) { @($n) } else { @($n, $next) }
    $taskSource = Join-Path $source 'src/updates_windows.rs'
    $taskChecker = [IO.File]::ReadAllText($taskSource)
    $baselineChecker = $taskChecker.Replace('        $registered.SetSecurityDescriptor($sddl, 16) # TASK_DONT_ADD_PRINCIPAL_ACE', '')
    if ($baselineChecker -ceq $taskChecker) { throw 'Could not preserve default task ownership in the baseline.' }
    $actions = $env:GITHUB_ACTIONS
    Push-Location -LiteralPath $source
    try {
        $env:GITHUB_ACTIONS = $null # Disable ANSI in the pinned vpk help captured by the packer.
        & cargo +1.101.0-x86_64-pc-windows-gnu fetch --locked --target x86_64-pc-windows-gnu
        if ($LASTEXITCODE) { throw 'Could not fetch the locked Windows GNU dependencies.' }
        foreach ($version in $versions) {
            [IO.File]::WriteAllText($taskSource, $(if ($version -ceq $n) { $baselineChecker } else { $taskChecker }))
            Set-SourceVersion $source $version
            & (Join-Path $source 'tools/pack_release.ps1') -Feed $buildFeed -Channel $channel `
                -CpuRuntimeArchiveDirectory $CpuRuntimeArchiveDirectory
            if ($version -ceq $n) { Copy-Item -LiteralPath $feedSetup -Destination $baselineSetup }
        }
    } finally {
        Pop-Location
        $env:GITHUB_ACTIONS = $actions
    }
    if (-not $release) {
        $stage = 'synthetic feed verification'
        $index = Read-Json (Join-Path $fixture.Feed 'releases.stable.json')
        foreach ($expected in @(@($n, 'Full'), @($next, 'Full'), @($next, 'Delta'))) {
            $kind = $expected[1].ToLowerInvariant()
            $name = "sidenote-$($expected[0])-stable-$kind.nupkg"
            $assets = @($index.Assets | Where-Object FileName -CEQ $name)
            $package = Get-Item -LiteralPath (Join-Path $fixture.Feed $name)
            if ($assets.Count -ne 1 -or $assets[0].PackageId -cne 'sidenote' -or
                $assets[0].Version -cne $expected[0] -or $assets[0].Type -cne $expected[1] -or
                $package.Length -le 0 -or $package.Length -ne $assets[0].Size -or
                (Get-FileHash -LiteralPath $package.FullName).Hash -ine $assets[0].SHA256) {
                throw "Expected a verified feed asset: $name."
            }
        }
        Write-Output 'Verified both full packages and the delta in the isolated feed.'
    }

    $stage = 'baseline clean install'
    $installed = Install-ProofFixture $fixture $baselineSetup $n
    $scheduler = New-Object -ComObject 'Schedule.Service'
    $scheduler.Connect()
    $taskOwner = $scheduler.GetFolder('\').GetTask($fixture.Task).GetSecurityDescriptor(1)
    if ([Security.AccessControl.RawSecurityDescriptor]::new($taskOwner).Owner.Value -ne 'S-1-5-32-544') {
        throw 'The baseline task did not inherit Administrators ownership.'
    }
    $listener = $installed.Listener
    $initialPointer = $installed.Pointer
    $reportPath = Join-Path $fixture.Updates 'update-report.json'

    $stage = 'update check and download'
    $checkExit = Invoke-UpdateCommand $fixture '--update-check'
    $report = Read-Json $reportPath
    Assert-Report $fixture $report $n
    if ($checkExit -ne 0) { throw "Update check failed: $($report.status.error)" }
    if ($report.status.phase -cne 'Ready' -or $report.status.version -cne $next -or $report.status.progress -ne 100) {
        throw "Update check did not download $next."
    }
    $readyPath = Join-Path $fixture.Updates 'update-ready.json'
    $original = [IO.File]::ReadAllBytes($readyPath)
    $ready = Read-Json $readyPath
    $hash = $ready[1].SHA256
    if ($release) {
        $download = Join-Path $fixture.Install "packages/$($release.Full.Name)"
        if ($ready[0] -cne $channel -or $ready[1].FileName -cne $release.Full.Name -or
            (Get-FileHash -LiteralPath $release.Full.FullName).Hash -ine $hash -or
            (Get-FileHash -LiteralPath $download).Hash -ine $hash) {
            throw 'The ready update does not match the verified full package.'
        }
        Write-Output "Downloaded update matches $($release.Full.Name) ($hash)."
    }
    $stage = 'checksum refusal'
    $replacement = if ($hash[0] -eq '0') { '1' } else { '0' }
    $ready[1].SHA256 = $replacement + $hash.Substring(1)
    try {
        ConvertTo-Json -InputObject $ready -Depth 10 | Set-Content -LiteralPath $readyPath -NoNewline
        $windowExit = Invoke-UpdateCommand $fixture '--update-window-start'
        Assert-PersistedChecksumRefusal $fixture $reportPath $windowExit
        $exitCode = Invoke-UpdateCommand $fixture '--update-apply'
        $refusal = Read-Json $reportPath
        Assert-Report $fixture $refusal $n
        Assert-PersistedChecksumRefusal $fixture $reportPath $exitCode
        if ((Get-Listener $fixture).ProcessId -ne $listener.ProcessId) { throw 'Checksum refusal disturbed the listener.' }
        [void](Assert-Fixture $fixture $n)
    } finally { [IO.File]::WriteAllBytes($readyPath, $original) }
    Write-Output 'Verified checksum refusal before the listener or install changed.'

    $stage = 'update apply and restart'
    $applyStarted = Get-Date
    if ((Invoke-UpdateCommand $fixture '--update-apply') -ne 0) {
        throw "Valid update apply failed: $((Read-Json $reportPath).status.error)"
    }
    $updated = Wait-Proof {
        $report = Read-Json $reportPath
        # Only the restarted CLI gets the peers flag. The Velopack hooks use the environment fallback.
        if ($report.current_version -ceq $next -and $report.peers_dir -ieq $fixture.Peers) { $report }
    } "The restarted app did not report $next."
    Assert-Report $fixture $updated $next
    Assert-UpdatedStatus $updated.status
    $newListener = Wait-Proof {
        Get-Listener $fixture | Where-Object { $_.ProcessId -ne $listener.ProcessId -and $_.CreationDate -ge $applyStarted }
    } 'The update did not restart the isolated listener.'
    $stage = 'updated installation verification'
    $finalPointer = Assert-Fixture $fixture $next
    if ($finalPointer.previous.generation -cne $initialPointer.current.generation) {
        throw 'The update did not retain the previous pipeline generation.'
    }
    $current = Split-Path -Parent $fixture.Exe
    foreach ($file in @('sidenote-asr.exe', 'sidenote-sync-worker.exe', 'onnxruntime.dll', 'onnxruntime_providers_shared.dll',
        'ONNXRuntime-LICENSE.txt', 'ONNXRuntime-ThirdPartyNotices.txt', 'LICENSE', 'THIRD_PARTY.md',
        'DEPENDENCY_NOTICES.md', 'DEPENDENCY_NOTICE_COVERAGE.json', 'assets/fonts/Inter-LICENSE.txt',
        'assets/fonts/Fraunces-LICENSE.txt', 'assets/fonts/Figtree-LICENSE.txt', 'assets/fonts/NotoSansDevanagari-LICENSE.txt',
        'assets/fonts/NotoSansTelugu-LICENSE.txt', 'assets/licenses/webpki-roots-CDLA-Permissive-2.0.txt',
        'assets/licenses/lucide-LICENSE.txt')) {
        if ((Get-Item -LiteralPath (Join-Path $current $file)).Length -le 0) { throw "Missing bundle file: $file." }
    }
    if ($release) { Assert-PackageExecutable $fixture $release }
    Write-Output "Verified $next, the restarted listener (PID $($newListener.ProcessId)), preserved fixtures and bundled runtime and notices."
    $stage = 'slow listener handoff'
    Assert-SlowListenerHandoff $fixture $next
} catch {
    $failed = $true
    Write-ProofFailure $stage $root.FullName $profileSubdirectory $FailureEvidenceDirectory
    if ($applyStarted) { Write-ProofUpdaterHookExitCode $root.FullName }
    throw
} finally {
    try {
        if ($fixture) { Remove-ProofFixture $fixture }
        $root.Delete($true)
    } catch {
        if (-not $failed) { Write-ProofFailure 'fixture cleanup' $root.FullName $profileSubdirectory $FailureEvidenceDirectory }
        throw
    }
}
