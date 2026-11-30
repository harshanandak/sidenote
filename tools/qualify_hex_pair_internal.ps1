. (Join-Path $PSScriptRoot 'qualify_hex_artifacts_internal.ps1')

function New-PairCommand([string]$Path, [string[]]$Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($Path)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    $info
}

function Invoke-PairCommand($Info, [string]$Step) {
    $Info.RedirectStandardOutput = $true
    $Info.RedirectStandardError = $true
    $process = [Diagnostics.Process]::Start($Info)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(120000) -or !$stdout.Wait(5000) -or !$stderr.Wait(5000)) {
            throw "$Step timed out."
        }
        @{ code = $process.ExitCode; text = $stdout.Result }
    } finally { $process.Dispose() }
}

function Read-PairReply($Result, [int]$Code, [string]$Status, [string]$Step, [int]$Protocol) {
    if ($Result.code -ne $Code -or !$Result.text -or $Result.text.Length -gt 65536) {
        throw "$Step failed or did not return a bounded reply."
    }
    try { $reply = ConvertFrom-Json -InputObject $Result.text -AsHashtable }
    catch { throw "$Step returned invalid JSON." }
    if ($reply -isnot [System.Collections.IDictionary] -or $reply.status -cne $Status -or $reply.version -cne $Protocol) {
        throw "$Step returned an unexpected reply."
    }
    $reply
}

function Get-PairArtifacts($Evidence, $Candidate) {
    $manifest = $Candidate.manifest
    $expected = @(Get-HexArtifacts $manifest)
    if ($Evidence.version -cne $manifest.version -or $Evidence.source_commit -cne $manifest.source_commit -or
        $Evidence.publish_run -ne $Candidate.publish_run -or $Evidence.protocol -ne $manifest.protocol -or
        $Evidence.artifacts.Count -ne $expected.Count) { throw 'Wrong Hex artifact evidence identity.' }
    foreach ($item in $expected) {
        $match = @($Evidence.artifacts | Where-Object { $_.target -ceq $item.target -and $_.kind -ceq $item.kind })
        if ($match.Count -ne 1 -or $match[0].bytes -ne $item.bytes -or $match[0].sha256 -cne $item.sha256 -or
            $match[0].url -cne $item.url -or $match[0].signature.status -cne 'Valid' -or
            ![string]::Equals($match[0].signature.signer, $manifest.signer) -or
            $match[0].signature.timestamped -isnot [bool] -or !$match[0].signature.timestamped) {
            throw 'Incomplete or mismatched Hex artifact evidence.'
        }
    }
    $expected
}

function Open-PairArtifact([string]$Path, $Artifact) {
    $file = [IO.File]::OpenRead($Path)
    try {
        if ($file.Length -ne $Artifact.bytes -or
            (Get-FileHash -InputStream $file -Algorithm SHA256).Hash -ine $Artifact.sha256) {
            throw "Hex $($Artifact.kind) does not match the verified release bytes."
        }
        $file
    } catch { $file.Dispose(); throw }
}

function Read-PairStatus($Run, [string]$Console, [string]$Executable, $Manifest, $Process, [switch]$Wait) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($Process.HasExited) { throw 'Hex exited before giving status.' }
        $result = & $Run 'status' $Console @('status', '--json')
        if (!$Wait -or $result.code -ne 3) { break }
        $absent = Read-PairReply $result 3 'error' 'Starting Hex status' $Manifest.protocol
        if ($absent.code -cne 'not-running') { throw 'Hex discovery failed.' }
        Start-Sleep -Milliseconds 100
    } while ($clock.Elapsed.TotalSeconds -lt 20)
    $s = Read-PairReply $result 0 'status' 'Hex status' $Manifest.protocol
    if ($s.app_version -cne $Manifest.version -or $s.pid -isnot [long] -or
        $s.meeting.state -cne 'idle' -or $s.capture.state -cne 'idle' -or
        $s.model -isnot [System.Collections.IDictionary] -or !$s.model.Contains('preparing') -or
        $null -ne $s.model.preparing -or $s.model.id -cnotmatch '^[a-zA-Z0-9_.-]{1,128}$' -or
        $s.listener.running -isnot [bool]) { throw 'Hex status is incomplete, busy, or for a different build.' }
    if ($s.pid -ne $Process.Id -or $Process.HasExited -or $Process.MainModule.FileName -ine $Executable) {
        throw 'Hex status does not belong to the verified executable.'
    }
    [ordered]@{
        version = $s.version; status = $s.status; app_version = $s.app_version; pid = $s.pid
        meeting = @{ state = $s.meeting.state }; capture = @{ state = $s.capture.state }
        model = @{ id = $s.model.id; preparing = $null }; listener = @{ running = $s.listener.running }
    }
}

function Stop-PairHex($Run, [string]$Console, $Status, $Process) {
    $null = Read-PairReply (& $Run 'quit' $Console @('quit', '--json')) 0 'done' 'Hex quit' $Status.version
    if (!$Process.WaitForExit(20000)) { throw 'Hex did not exit gracefully.' }
    if ($Process.ExitCode -ne 0) { throw 'Hex exited with an error.' }
    $reply = Read-PairReply (& $Run 'status' $Console @('status', '--json')) 3 'error' 'Stopped Hex status' $Status.version
    if ($reply.code -cne 'not-running') { throw 'Hex still answers after exit.' }
}

function Invoke-HexPair($Evidence, $Candidate, $Paths, [string]$Target, [scriptblock]$Run) {
    $manifest = $Candidate.manifest
    $artifacts = @(Get-PairArtifacts $Evidence $Candidate)
    $native = @{}
    foreach ($item in $artifacts | Where-Object target -CEQ $Target) { $native[$item.kind] = $item }
    if ($native.Count -ne 3 -or [IO.Directory]::Exists($Paths.install)) { throw 'Use a clean native Hex runner.' }
    $installer = Open-PairArtifact $Paths.installer $native.installer
    try {
        $result = & $Run 'install' $Paths.installer @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-')
        if ($result.code -ne 0) { throw 'Hex installation failed.' }
    } finally { $installer.Dispose() }
    $pointer = Join-Path $Paths.install 'current-version'
    if ([IO.File]::ReadAllText($pointer).Trim() -cne $manifest.version) {
        throw 'Hex installation selected a different version.'
    }
    $folder = Join-Path $Paths.install "versions/$($manifest.version)"
    $exe = Join-Path $folder 'hex.exe'
    $cli = Join-Path $folder 'hex.com'
    $exeGuard = Open-PairArtifact $exe $native.exe
    try {
        $cliGuard = Open-PairArtifact $cli $native.console
        $process = $null
        try {
            $process = & $Run 'start' $exe @('app', '--hidden')
            $before = Read-PairStatus $Run $cli $exe $manifest $process -Wait
            Stop-PairHex $Run $cli $before $process
            $process.Dispose()
            $process = & $Run 'start' $exe @('app', '--hidden')
            $after = Read-PairStatus $Run $cli $exe $manifest $process -Wait
            if ($after.pid -eq $before.pid -or $after.model.id -cne $before.model.id) { throw 'Hex relaunch identity or model changed unexpectedly.' }
            $inputs = Invoke-PairPublicChecks $Run $Paths $cli $manifest.protocol
            $final = Read-PairStatus $Run $cli $exe $manifest $process
            if ($final.pid -ne $after.pid -or $final.model.id -cne $after.model.id) { throw 'Public pair proof changed the running Hex identity or model.' }
            Stop-PairHex $Run $cli $final $process
            if ([IO.File]::ReadAllText($pointer).Trim() -cne $manifest.version) { throw 'Hex version pointer changed during the proof.' }
            @{ target = $Target; source_commit = $manifest.source_commit; publish_run = $Candidate.publish_run
                artifacts = $artifacts; before = $before; after = $after; inputs = $inputs; public_checks = 'passed' }
        } finally {
            if ($process) { $process.Dispose() }
            $cliGuard.Dispose()
        }
    } finally { $exeGuard.Dispose() }
}

function Invoke-PairPublicChecks($Run, $Paths, [string]$Console, [int]$Protocol) {
    $files = [Collections.Generic.List[IO.FileStream]]::new()
    $identities = @{}
    try {
        foreach ($name in 'sidenote', 'audio') {
            $file = [IO.File]::OpenRead($Paths[$name])
            $files.Add($file)
            $identities[$name] = (Get-FileHash -Algorithm SHA256 -InputStream $file).Hash.ToLowerInvariant()
        }
        $probe = Read-PairReply (& $Run 'public probe' $Paths.probe @($Paths.sidenote, $Console, $Paths.audio)) 0 'passed' 'Public pair proof' $Protocol
        foreach ($check in 'capture', 'stop', 'transcript', 'listener', 'reconciliation') {
            if ($probe[$check] -isnot [bool] -or !$probe[$check]) { throw "Public pair proof did not pass $check." }
        }
        $identities
    } finally { foreach ($file in $files) { $file.Dispose() } }
}
