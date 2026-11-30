param([string]$Scenario, [string]$FixtureRoot, [switch]$Preparation)
$ErrorActionPreference = 'Stop'
$cases = [ordered]@{
    success = ''; input_mismatch = 'stage'; copy_missing = 'stage'; admit_missing = 'admit'; evidence_missing = 'evidence'
    install_exit = 'install'; install_stray = 'install'; exe_tampered = 'verify-install'; console_tampered = 'verify-install'
    binaries_swapped = 'verify-install'; pointer_missing = 'verify-install'; pointer_crlf = 'verify-install'
    pointer_no_lf = 'verify-install'; pointer_other = 'verify-install'; extra_file = 'verify-install'
    ready_timeout = 'ready'; late_ready = 'ready'; status_pid = 'ready'; status_oversize = 'ready'; malformed_preparing = 'ready'
    quit_reply = 'quit'; resident_exit = 'quit'; stray_after_quit = 'quit'; not_stopped = 'stopped'
    relaunch_pid = 'relaunch'; probe_failed = 'probe'; probe_exit = 'probe'
}
$prepareCases = [ordered]@{
    success = ''; invalid_provenance = 'input'; stale_source = 'input'; input_mismatch = 'input'; copy_missing = 'input'
    audio_mismatch = 'input'; evidence_missing = 'evidence'; evidence_changed = 'evidence'; install_exit = 'install'; install_stray = 'install'
    binaries_swapped = 'verify-install'; exe_digest = 'verify-install'; console_digest = 'verify-install'
    pointer_crlf = 'verify-install'; status_pid = 'ready'; relaunch_pid = 'relaunch'
    quit_reply = 'quit'; not_stopped = 'stopped'
}
$ps = Join-Path $PSHOME 'pwsh.exe'
$wrapper = Join-Path $PSScriptRoot 'qualify_hex_pair.ps1'
function Assert($condition, $label) { if (!$condition) { throw "FAIL pair.$Scenario ($label)" } }
if (!$Scenario) {
    $FixtureRoot = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ('hex-proof-path-canary-' + [guid]::NewGuid()))).FullName
    $source = Join-Path $PSScriptRoot 'hex_proof_fake.cs'
    $fake = Join-Path $FixtureRoot 'fake.exe'
    $compile = "Add-Type -Path '$($source.Replace("'", "''"))' -OutputAssembly '$($fake.Replace("'", "''"))' -OutputType ConsoleApplication -ReferencedAssemblies System.dll,System.Web.Extensions.dll -ErrorAction Stop"
    try {
        & powershell.exe -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($compile)))
        if ($LASTEXITCODE) { throw 'Pair fake compile failed.' }
        foreach ($mode in $cases.Keys) {
            & $ps -NoProfile -File $PSCommandPath -Scenario $mode -FixtureRoot $FixtureRoot
            if ($LASTEXITCODE) { throw "FAIL pair.$mode (child exit=$LASTEXITCODE)" }
        }
        foreach ($mode in $prepareCases.Keys) {
            & $ps -NoProfile -File $PSCommandPath -Scenario $mode -FixtureRoot $FixtureRoot -Preparation
            if ($LASTEXITCODE) { throw "FAIL qualification.prepare.$mode (child exit=$LASTEXITCODE)" }
        }
        'ok qualification.prepare.frozen_inputs'
        'ok qualification.prepare'
        'ok pair.fixed_messages'
    } finally { [IO.Directory]::Delete($FixtureRoot, $true) }
    return
}

if ($Preparation) { . (Join-Path $PSScriptRoot 'qualify_hex_prepare_internal.ps1') }
else { . (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1') }
$fixtureName = if ($Preparation) { "prepare-$Scenario" } else { $Scenario }
$root = [IO.Directory]::CreateDirectory((Join-Path $FixtureRoot $fixtureName)).FullName
$root = [HexProofRunner]::CanonicalDirectory($root)
$null = [IO.File]::WriteAllText((Join-Path $root 'fake-scenario.json'), (ConvertTo-Json $Scenario -Compress))
$fake = Join-Path $FixtureRoot 'fake.exe'
$bytes = [IO.File]::ReadAllBytes($fake)
$paths = @{ Evidence = Join-Path $root 'evidence.json'; Installer = Join-Path $root 'installer.exe'; Sidenote = $fake; Audio = $fake; Probe = $fake }
[IO.File]::WriteAllBytes($paths.Installer, $bytes)
$sourceExe = Join-Path $root 'hex.exe'
$sourceConsole = Join-Path $root 'hex.com'
[IO.File]::WriteAllBytes($sourceExe, [byte[]]($bytes + 1))
[IO.File]::WriteAllBytes($sourceConsole, [byte[]]($bytes + 2))
function Digest($path) {
    $file = [IO.File]::OpenRead($path)
    try { [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($file)).ToLowerInvariant() }
    finally { $file.Dispose() }
}
$candidate = Get-HexCandidate 'dev-1782'
$target = 'windows_x86_64'
$manifest = $candidate.manifest
$pin = $manifest[$target]
$pin.installer = @{ bytes = $bytes.Length; sha256 = Digest $paths.Installer }
$pin.exe = @{ bytes = $bytes.Length + 1; sha256 = Digest $sourceExe }
$pin.console = @{ bytes = $bytes.Length + 1; sha256 = Digest $sourceConsole }
$hashes = @{ Sidenote = Digest $paths.Sidenote; Audio = Digest $paths.Audio; Probe = Digest $paths.Probe }
$evidence = [ordered]@{ version = $manifest.version; source_commit = $manifest.source_commit; protocol = 6; publish_run = $candidate.publish_run
    artifacts = @(Get-HexArtifacts $manifest | ForEach-Object {
        @{ target = $_.target; kind = $_.kind; url = $_.url; bytes = $_.bytes; sha256 = $_.sha256
            signature = @{ status = 'Valid'; signer = $manifest.signer; timestamped = $true } }
    }) }
if ($Preparation -and $Scenario -ceq 'evidence_changed') { $evidence.artifacts[0].signature.timestamped = $false }
if ($Scenario -cne 'evidence_missing') { [IO.File]::WriteAllText($paths.Evidence, ($evidence | ConvertTo-Json -Depth 8)) }
if ($Scenario -ceq 'input_mismatch') { $bytes[0] = 0; [IO.File]::WriteAllBytes($paths.Installer, $bytes) }
if ($Scenario -ceq 'copy_missing') { [IO.File]::Delete($paths.Installer) }
$workRoot = if ($Scenario -ceq 'admit_missing') { Join-Path $root 'missing' } else { $root }
$trace = [Collections.Generic.List[string]]::new()
$results = [Collections.Generic.List[object]]::new()
$limits = @{ Overall = 30000; Install = 3000; Ready = 3000; Command = 10000; Quit = 3000; Probe = 6000 }
$prepareSource = 'a' * 40
$fixtureResidentPids = [Collections.Generic.List[int]]::new()
$fixtureInstallDrain = @{}
function Invoke-PreparationFixture {
    $stage = [IO.Directory]::CreateDirectory((Join-Path $root 'preparation-inputs')).FullName
    if ([IO.File]::Exists($paths.Installer)) { [IO.File]::Copy($paths.Installer, (Join-Path $stage 'HexSetup.exe')) }
    if ([IO.File]::Exists($paths.Evidence)) { [IO.File]::Copy($paths.Evidence, (Join-Path $stage 'evidence.json')) }
    $speech = [Text.Encoding]::UTF8.GetBytes('public speech fixture')
    $wave = Join-Path $stage 'public-audio.wav'
    [IO.File]::WriteAllBytes($wave, $speech)
    $fixturePins = Get-HexQualificationPins
    $fixturePins.hex_files['HexSetup.exe'] = $pin.installer
    $fixturePins.public_speech.bytes = $speech.Length
    $fixturePins.public_speech.sha256 = Digest $wave
    $frozenFixturePins = $fixturePins | ConvertTo-Json -Depth 8
    $fixturePins.mode = 'prepare'
    $fixturePins.sidenote = @{ source_commit = $prepareSource }
    switch ($Scenario) {
        invalid_provenance { $fixturePins.public_speech.Remove('license') }
        stale_source { $fixturePins.sidenote.source_commit = 'b' * 40 }
        audio_mismatch { [IO.File]::WriteAllText($wave, 'public speech altered') }
    }
    $fixturePrepareCandidate = $candidate
    function Get-HexCandidate([string]$Version) {
        if ($Version -cne 'dev-1782') { throw 'Unexpected preparation candidate.' }
        $fixturePrepareCandidate
    }
    function Get-HexQualificationPins { $frozenFixturePins | ConvertFrom-Json -AsHashtable }
    if ($Scenario -ceq 'relaunch_pid') {
        $nativePidRead = ${function:Get-HexPairResidentPid}
        function Get-HexPairResidentPid($Resident) {
            $fixtureResidentPids.Add((& $nativePidRead $Resident))
            $fixtureResidentPids[0]
        }
    }
    if ($Scenario -ceq 'install_stray') {
        $readInstallDeadline = ${function:Get-HexPairInstallDeadline}
        $drainInstallerJob = ${function:Assert-HexPairEmpty}
        function Get-HexPairInstallDeadline($Runner, [int]$Budget) {
            $fixtureInstallDrain.Budget = $Budget
            $fixtureInstallDrain.Expected = & $readInstallDeadline $Runner $Budget
            $fixtureInstallDrain.Expected
        }
        function Assert-HexPairEmpty($Runner, [long]$Until) {
            $fixtureInstallDrain.Actual = $Until
            & $drainInstallerJob $Runner $Until
        }
    }
    Invoke-HexInstallerPreparation $workRoot $stage ($fixturePins | ConvertTo-Json -Depth 8) $prepareSource $limits $trace 'work'
}
$failure = ''
try {
    & {
        if ($Preparation) { Invoke-PreparationFixture }
        else { Invoke-HexPairQualification $workRoot $paths $hashes $candidate $target $limits $trace 'work' }
    } | ForEach-Object { $results.Add($_) }
}
catch { $failure = $_.Exception.Message }
$finished = [DateTime]::UtcNow.Ticks
$work = Join-Path $root 'work'
$run = Join-Path $work 'run'
$calls = @(if ([IO.File]::Exists((Join-Path $run 'calls.jsonl'))) {
    [IO.File]::ReadLines((Join-Path $run 'calls.jsonl')) | ForEach-Object { ConvertFrom-Json -AsHashtable $_ }
})
$step = if ($Preparation) { $prepareCases[$Scenario] } else { $cases[$Scenario] }
if ($step) {
    Assert ($failure -ceq "Hex pair qualification failed: $step." -and !$results.Count) "expected=$step, stderr length=$($failure.Length), output count=$($results.Count)"
    if ($step -cin 'input', 'admit', 'evidence', 'stage', 'verify-install') {
        Assert ($calls.Count -eq [int]($step -ceq 'verify-install')) "unexpected launch count=$($calls.Count)"
    }
    if ($Scenario -cin 'late_ready', 'status_oversize') {
        $limit = if ($Scenario -ceq 'late_ready') { 3900 } else { 2500 }
        $elapsed = ($finished - $calls[-1].ticks) / 10000
        Assert ($calls[-1].args[0] -ceq 'status' -and $elapsed -lt $limit) "status elapsed=$elapsed ms, limit=$limit"
    }
    if ($Scenario -ceq 'ready_timeout') { Assert ($calls.Count -gt 4) "valid preparation did not retry (calls=$($calls.Count))" }
    if ($Scenario -ceq 'malformed_preparing') { Assert ($calls.Count -eq 4) "malformed reply retried (calls=$($calls.Count))" }
    if ($Scenario -ceq 'install_stray') {
        $beat = Join-Path $run 'heartbeat'
        $length = [IO.FileInfo]::new($beat).Length
        Start-Sleep -Milliseconds 200
        Assert (($trace -join ',') -ceq 'terminate,empty,close-process,release-files,close-job' -and
            $length -gt 0 -and [IO.FileInfo]::new($beat).Length -eq $length) "cleanup trace=$($trace -join ','), heartbeat=$length"
        if ($Preparation) { 'ok qualification.prepare.cleanup' } else { 'ok pair.cleanup_order' }
    }
    if ($Preparation) {
        if ($Scenario -ceq 'relaunch_pid') {
            Assert ($fixtureResidentPids.Count -eq 2 -and $fixtureResidentPids[0] -gt 0 -and
                $fixtureResidentPids[1] -gt 0 -and $fixtureResidentPids[0] -ne $fixtureResidentPids[1]) 'two distinct native PID reads'
        }
        if ($Scenario -ceq 'install_stray') {
            Assert ($fixtureInstallDrain.Budget -eq $limits.Install -and $fixtureInstallDrain.Expected -gt 0 -and
                $fixtureInstallDrain.Actual -eq $fixtureInstallDrain.Expected) 'installer drain must use the install deadline'
        }
        if ($Scenario -cin 'exe_digest', 'console_digest') {
            Assert ($calls[0].args[0] -ceq '/VERYSILENT') 'only the installer should launch'
            $installed = Join-Path $work "profile\roaming\hex\versions\$($manifest.version)"
            foreach ($image in 'exe', 'console') {
                $name = if ($image -ceq 'exe') { 'hex.exe' } else { 'hex.com' }
                $path = Join-Path $installed $name
                $matches = (Digest $path) -ceq $pin[$image].sha256
                Assert ([IO.FileInfo]::new($path).Length -eq $pin[$image].bytes -and
                    $matches -eq ($Scenario -cne "${image}_digest")) "independent installed digest for $name"
            }
        }
        if ($step -ceq 'input') { "ok qualification.prepare.frozen_inputs.$Scenario" }
        else { "ok qualification.prepare.$Scenario" }
        return
    }
    "ok pair.$($Scenario -creplace '^pointer_(crlf|no_lf|other)$', 'pointer_bytes/$1')"
    return
}
Assert (!$failure -and $results.Count -eq 1) "success stderr length=$($failure.Length), output count=$($results.Count)"
$install = Join-Path $work 'profile\roaming\hex'
$exe = Join-Path $install "versions\$($manifest.version)\hex.exe"
$console = Join-Path $install "versions\$($manifest.version)\hex.com"
$images = @{ i = Join-Path $work 'inputs\HexSetup.exe'; x = $exe; c = $console; p = Join-Path $work 'inputs\public-probe.exe' }
$steps = 'i/install', 'x/app', 'c/status', 'x/status', 'c/quit', 'x/quit', 'c/status', 'x/status', 'x/app',
    'c/status', 'x/status', 'p/probe', 'c/quit', 'x/quit', 'c/status', 'x/status'
if ($Preparation) { $steps = @($steps | Where-Object { $_ -cne 'p/probe' }) }
Assert ($calls.Count -eq $steps.Count) "launch count=$($calls.Count), expected=$($steps.Count)"
for ($i = 0; $i -lt $steps.Count; $i++) {
    $key, $verb = $steps[$i].Split('/')
    $argv = switch ($verb) {
        install { '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER', "/DIR=$install", "/LOG=$(Join-Path $work 'logs\setup.log')" }
        app { 'app', '--hidden' }
        probe { (Join-Path $work 'inputs\sidenote.exe'), $console, (Join-Path $work 'inputs\public-audio.wav') }
        default { $verb, '--json' }
    }
    Assert ($calls[$i].image -ceq $images[$key] -and $calls[$i].directory -ceq $run -and $calls[$i].updates -ceq '1' -and
        $calls[$i].profile -ceq (Join-Path $work 'profile') -and ($calls[$i].args -join [char]0) -ceq ($argv -join [char]0)) "launch $i ($verb, argc=$($calls[$i].args.Count))"
}
$json = $results[0] | ConvertTo-Json -Depth 8
if ($Preparation) {
    $result = $results[0]
    $keys = 'mode,status,target,version,source_commit,publish_run,artifacts,before,after,relaunch_new_pid,sidenote_source_commit,public_audio_sha256'
    Assert (($result.Keys -join ',') -ceq $keys -and $result.mode -ceq 'prepare' -and $result.status -ceq 'prepared' -and
        $result.sidenote_source_commit -ceq $prepareSource -and $result.target -ceq $target -and
        $result.before.app_version -ceq $manifest.version -and $result.after.app_version -ceq $manifest.version -and
        $result.public_audio_sha256 -ceq (Digest (Join-Path $root 'preparation-inputs\public-audio.wav')) -and
        $json -cnotmatch 'hex-proof-(path|output)-canary|"pid"|"probe"') 'sanitized preparation projection'
    Assert ($calls[1].pid -ne $calls[8].pid -and $result.relaunch_new_pid -ceq $true) 'distinct relaunch'
    Assert (([IO.File]::ReadAllText((Join-Path $run 'guards'))) -ceq '3') 'installed images and pointer guarded'
    foreach ($name in 'sidenote.exe', 'public-audio.wav', 'public-probe.exe') {
        Assert (!(Test-Path -LiteralPath (Join-Path $work "inputs\$name"))) 'preparation must stage only the installer'
    }
    $fullFailure = ''
    try { $null = Read-HexProbeReply $json 0 } catch { $fullFailure = $_.Exception.Message }
    Assert ($fullFailure -ceq 'Unexpected or duplicate property in manifest: probe') 'full probe must reject preparation evidence'
    'ok qualification.prepare.install'
    'ok qualification.prepare.lifecycle'
    'ok qualification.prepare.evidence'
    return
}
Assert ($calls[1].pid -ne $calls[8].pid -and $results[0].relaunch_new_pid -ceq $true -and
    ($results[0].Keys -join ',') -ceq 'target,version,source_commit,publish_run,artifacts,before,after,relaunch_new_pid,probe' -and
    $json -cnotmatch 'hex-proof-path-canary|"pid"') "projection keys=$($results[0].Count), distinct PID=$($calls[1].pid -ne $calls[8].pid)"
Assert (([IO.File]::ReadAllText((Join-Path $run 'guards'))) -ceq '3') 'resident writes must be refused by all three guards'
$writer = [IO.File]::Open($console, 'Open', 'Write', 'ReadWrite, Delete')
$writer.Dispose()
'ok pair.guards_hold'
'ok pair.success'
$inputs = '-WorkRoot', $root, '-ArtifactEvidence', $paths.Evidence, '-Installer', $paths.Installer,
    '-Sidenote', $paths.Sidenote, '-PublicAudio', $paths.Audio, '-PublicProbe', $paths.Probe,
    '-SidenoteSha256', $hashes.Sidenote, '-PublicAudioSha256', $hashes.Audio, '-PublicProbeSha256', $hashes.Probe
$runnerKind = $env:RUNNER_ENVIRONMENT
try {
    foreach ($mode in 'dot', 'missing', 'version', 'self-hosted') {
        $command = switch ($mode) {
            dot { '-Command', ". '$($wrapper.Replace("'", "''"))'" }
            missing { '-File', $wrapper }
            version { ('-File', $wrapper, '-Candidate', 'unapproved') + $inputs }
            default { $env:RUNNER_ENVIRONMENT = 'self-hosted'; ('-File', $wrapper) + $inputs }
        }
        $result = @(& $ps -NoProfile @command 2>&1)
        Assert ($LASTEXITCODE -eq 1 -and ($result -join [char]10) -ceq 'Hex pair qualification failed: input.') "wrapper refusal $mode (exit=$LASTEXITCODE, lines=$($result.Count))"
    }
} finally { $env:RUNNER_ENVIRONMENT = $runnerKind }
'ok pair.wrapper_refusals'
foreach ($file in 'qualify_hex_pair_internal.ps1', 'hex_proof_workspace.ps1') {
    $ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $file), [ref]$null, [ref]$null)
    $hashing = if ($file -clike '*workspace*') {
        $ast.FindAll({ param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -cin 'Copy-ProofInput', 'Open-ProofFile' }, $true)
    } else { $ast }
    foreach ($scope in $hashing) {
        $bad = $scope.Find({ param($node) $node -is [Management.Automation.Language.CommandAst] -and
            $node.GetCommandName() -in 'Get-FileHash', 'Get-Item', 'Get-Content', 'Resolve-Path', 'Join-Path' }, $true)
        Assert (!$bad) "integrity cmdlet in $file"
    }
}
'ok pair.no_cmdlets'
