#Requires -Version 7.2
param(
    [string]$ArtifactEvidence,
    [string]$Installer,
    [string]$Sidenote,
    [string]$PublicAudio,
    [string]$PublicProbe
)

# The hosted proof supplies the packaged Sidenote, public audio and the executable probe.
if ($MyInvocation.InvocationName -eq '.') { throw 'Run the pair qualifier with -File.' }
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted') {
    throw 'Use a disposable GitHub-hosted Windows runner.'
}
. (Join-Path $PSScriptRoot 'qualify_hex_pair_internal.ps1')
$target = switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    X64 { 'windows_x86_64' }
    Arm64 { 'windows_aarch64' }
    default { throw 'Unsupported native runner architecture.' }
}
$evidence = Get-Content -LiteralPath $ArtifactEvidence -Raw | ConvertFrom-Json -AsHashtable
$candidate = Get-HexCandidate ($evidence.version -creplace '^0\.0\.0-', '')
$paths = @{ install = Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'hex' }
if ([Diagnostics.Process]::GetProcessesByName('hex').Length -ne 0) { throw 'Hex is already running on this runner.' }
foreach ($name in 'Installer', 'Sidenote', 'PublicAudio', 'PublicProbe') {
    $path = (Get-Item -LiteralPath (Get-Variable $name -ValueOnly)).FullName
    if (![IO.File]::Exists($path)) { throw "Missing runner input $name." }
    $key = switch ($name) { PublicAudio { 'audio' } PublicProbe { 'probe' } default { $name } }
    $paths[$key] = $path
}
Invoke-HexPair $evidence $candidate $paths $target {
    param($step, $path, $arguments)
    $info = New-PairCommand $path $arguments
    if ($step -eq 'start') { [Diagnostics.Process]::Start($info) }
    else { Invoke-PairCommand $info $step }
} | ConvertTo-Json -Depth 8
