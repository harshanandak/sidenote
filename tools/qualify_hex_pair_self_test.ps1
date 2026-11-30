#Requires -Version 7.2
param([string]$Step, [string]$Root, [string]$Fault, [string]$ArgumentJson)
$ErrorActionPreference = 'Stop'

if ($Step) {
    $arguments = ConvertFrom-Json -InputObject $ArgumentJson -NoEnumerate
    $install = Join-Path $Root 'installed Hex'
    $version = '0.0.0-dev-1782'
    $folder = Join-Path $install "versions/$version"
    $reply = @{ version = 6; status = 'done' }
    switch ($Step) {
        install {
            if ($arguments -join ' ' -cne '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP-') { exit 21 }
            $installer = [IO.File]::OpenRead((Join-Path $Root 'Hex Setup.exe'))
            $installer.Dispose()
            try { [IO.File]::Open((Join-Path $Root 'Hex Setup.exe'), 'Open', 'Write', 'None').Dispose(); exit 25 }
            catch [IO.IOException] {}
            if ($Fault -eq 'install failure') { exit 17 }
            $null = [IO.Directory]::CreateDirectory($folder)
            [IO.File]::WriteAllText((Join-Path $install 'current-version'), $version)
            [IO.File]::Copy('/usr/bin/dash', (Join-Path $folder 'hex.exe'))
            [IO.File]::WriteAllText((Join-Path $folder 'hex.com'), 'fixture console')
        }
        status {
            if ($arguments -join ' ' -cne 'status --json') { exit 21 }
            if ($Fault -eq 'missing status') { exit 0 }
            if ([IO.File]::Exists((Join-Path $Root 'quit'))) {
                @{ version = 6; status = 'error'; code = 'not-running' } | ConvertTo-Json -Compress
                exit 3
            }
            $reply.status = 'status'
            $reply.app_version = $version
            $reply.pid = [long][IO.File]::ReadAllText((Join-Path $Root 'pid'))
            $reply.meeting = @{state = 'idle'; title = 'unretained fixture title'}
            $reply.capture = @{state = 'idle'}
            $reply.listener = @{running = $true}
            $reply.model = @{id = 'public-model'; preparing = $null}
            if ($Fault -eq 'missing model field') { $reply.model.Remove('preparing') }
        }
        quit {
            if ($arguments -join ' ' -cne 'quit --json' -or $Fault -eq 'quit failure') { exit 21 }
            [IO.File]::WriteAllText((Join-Path $Root 'quit'), '')
        }
        'public probe' {
            if ($arguments.Count -ne 3 -or $arguments[0] -cne (Join-Path $Root 'public Sidenote') -or
                $arguments[1] -cne (Join-Path $folder 'hex.com') -or $arguments[2] -cne (Join-Path $Root 'public audio.wav')) { exit 21 }
            foreach ($path in $arguments) {
                [IO.File]::OpenRead($path).Dispose()
                try { [IO.File]::Open($path, 'Open', 'Write', 'None').Dispose(); exit 25 }
                catch [IO.IOException] {}
            }
            $reply.status = 'passed'
            foreach ($check in 'capture', 'stop', 'transcript', 'listener', 'reconciliation') { $reply[$check] = $true }
            if ($Fault -eq 'failed probe') { $reply.transcript = $false }
            if ($Fault -eq 'changed pointer') { [IO.File]::WriteAllText((Join-Path $install 'current-version'), 'different fixture') }
        }
        default { exit 22 }
    }
    $reply | ConvertTo-Json -Depth 5 -Compress
    exit 0
}

. (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1')
$runRoot = Join-Path ([IO.Path]::GetTempPath()) ('hex pair test ' + [guid]::NewGuid().ToString('N'))
$null = [IO.Directory]::CreateDirectory($runRoot)
function Test-Fixture([string]$Case, [string]$Expected) {
    $root = Join-Path $runRoot $Case
    $null = [IO.Directory]::CreateDirectory($root)
    $paths = @{ install = Join-Path $root 'installed Hex'; installer = Join-Path $root 'Hex Setup.exe'
        sidenote = Join-Path $root 'public Sidenote'; audio = Join-Path $root 'public audio.wav'; probe = 'fixture probe' }
    [IO.File]::WriteAllText($paths.installer, 'fixture installer')
    [IO.File]::WriteAllText($paths.sidenote, 'fixture Sidenote')
    [IO.File]::WriteAllText($paths.audio, 'fixture public audio')
    $fixture = Get-HexCandidate 'dev-1782'
    foreach ($arch in 'windows_x86_64', 'windows_aarch64') {
        $asset = $fixture.manifest[$arch]
        $asset.installer = @{ bytes = 17; sha256 = (Get-FileHash -LiteralPath $paths.installer).Hash.ToLowerInvariant() }
        $asset.exe = @{ bytes = (Get-Item -LiteralPath '/usr/bin/dash').Length; sha256 = (Get-FileHash -LiteralPath '/usr/bin/dash').Hash.ToLowerInvariant() }
        $asset.console = @{ bytes = 15; sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes('fixture console'))).ToLowerInvariant() }
    }
    $artifacts = @(Get-HexArtifacts $fixture.manifest)
    foreach ($artifact in $artifacts) {
        $artifact | Add-Member -NotePropertyName signature -NotePropertyValue @{status = 'Valid'; signer = $fixture.manifest.signer; timestamped = $true }
    }
    $evidence = @{version = $fixture.manifest.version; source_commit = $fixture.manifest.source_commit
        protocol = 6; publish_run = $fixture.publish_run; artifacts = $artifacts }
    if ($Case -eq 'wrong tuple') { $artifacts[5].sha256 = 'wrong' }
    if ($Case -eq 'installer tamper') { [IO.File]::WriteAllText($paths.installer, 'altered installer') }
    $workers = [Collections.Generic.List[Diagnostics.Process]]::new()
    $result = $null
    try {
        $result = Invoke-HexPair $evidence $fixture $paths 'windows_x86_64' {
            param($operation, $file, $argv)
            if ($operation -eq 'start') {
                if ($argv -join ' ' -cne 'app --hidden' -or [IO.Path]::GetFileName($file) -cne 'hex.exe') { throw 'Incorrect app launch.' }
                $quit = Join-Path $root 'quit'
                [IO.File]::Delete($quit)
                $code = if ($Case -eq 'bad app exit') { 23 } else { 0 }
                $command = New-PairCommand $file @('-c', 'while [ -d "$3" ] && [ ! -e "$1" ]; do sleep .05; done; exit "$2"', 'fixture', $quit, "$code", $root)
                $worker = [Diagnostics.Process]::Start($command)
                $workers.Add($worker)
                $reportedPid = if ($Case -eq 'wrong process') { $PID } else { $worker.Id }
                [IO.File]::WriteAllText((Join-Path $root 'pid'), [string]$reportedPid)
                return $worker
            }
            $info = New-PairCommand (Join-Path $PSHOME 'pwsh') @('-NoProfile', '-File', $PSCommandPath,
                '-Step', $operation, '-Root', $root, '-Fault', $Case, '-ArgumentJson', (ConvertTo-Json -InputObject $argv -Compress))
            Invoke-PairCommand $info $operation
        }
        if ($Expected) { throw 'Unexpected success.' }
        if ($result.public_checks -cne 'passed' -or $result.before.pid -eq $result.after.pid -or
            $result.artifacts.Count -ne 6 -or $result.inputs.audio -ine (Get-FileHash -LiteralPath $paths.audio).Hash -or
            ($result | ConvertTo-Json -Depth 8) -match 'unretained fixture title') {
            throw 'Incomplete or unsanitized pair evidence.'
        }
    } catch {
        if (!$Expected -or $result -or $_.Exception.Message -notlike "*$Expected*") { throw }
    } finally {
        [IO.File]::WriteAllText((Join-Path $root 'quit'), '')
        foreach ($worker in $workers) { $worker.Dispose() }
    }
}

try {
    Test-Fixture 'ok' ''
    Test-Fixture 'wrong tuple' 'mismatched Hex artifact evidence'
    Test-Fixture 'installer tamper' 'verified release bytes'
    Test-Fixture 'install failure' 'Hex installation failed'
    Test-Fixture 'missing status' 'Hex status failed'
    Test-Fixture 'missing model field' 'Hex status is incomplete'
    Test-Fixture 'wrong process' 'verified executable'
    Test-Fixture 'quit failure' 'Hex quit failed'
    Test-Fixture 'bad app exit' 'Hex exited with an error'
    Test-Fixture 'failed probe' 'did not pass transcript'
    Test-Fixture 'changed pointer' 'version pointer changed'
    'Hex pair qualification self-test passed.'
} finally { [IO.Directory]::Delete($runRoot, $true) }
