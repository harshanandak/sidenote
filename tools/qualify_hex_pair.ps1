#Requires -Version 7.2
param(
    [string]$WorkRoot, [string]$ArtifactEvidence, [string]$Installer, [string]$Sidenote,
    [string]$PublicAudio, [string]$PublicProbe, [string]$SidenoteSha256, [string]$PublicAudioSha256,
    [string]$PublicProbeSha256, [string]$Candidate = 'dev-1782'
)
$ErrorActionPreference = 'Stop'
$failure = 'Hex pair qualification failed: input.'
try {
    if ($MyInvocation.InvocationName -eq '.' -or !$IsWindows -or
        $env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or !$WorkRoot) { throw $failure }
    foreach ($path in $ArtifactEvidence, $Installer, $Sidenote, $PublicAudio, $PublicProbe) {
        if (!$path -or ![IO.Path]::IsPathFullyQualified($path)) { throw $failure }
    }
    foreach ($digest in $SidenoteSha256, $PublicAudioSha256, $PublicProbeSha256) {
        if ($digest -cnotmatch '\A[0-9a-f]{64}\z') { throw $failure }
    }
    . ([IO.Path]::Combine($PSScriptRoot, 'qualify_hex_pair_internal.ps1'))
    $pin = Get-HexCandidate $Candidate
    $target = switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
        X64 { 'windows_x86_64' }
        Arm64 { 'windows_aarch64' }
        default { throw $failure }
    }
    $paths = @{ Evidence = $ArtifactEvidence; Installer = $Installer; Sidenote = $Sidenote; Audio = $PublicAudio; Probe = $PublicProbe }
    $hashes = @{ Sidenote = $SidenoteSha256; Audio = $PublicAudioSha256; Probe = $PublicProbeSha256 }
    $limits = @{ Overall = 1200000; Install = 300000; Command = 20000; Ready = 20000; Quit = 20000; Probe = 300000 }
    $result = Invoke-HexPairQualification $WorkRoot $paths $hashes $pin $target $limits
    $result | ConvertTo-Json -Depth 8
} catch {
    if ($_.Exception.Message -cmatch ('\AHex pair qualification failed: (?:input|admit|stage|evidence|install|verify-install|start|ready|' +
            'quit|stopped|relaunch|probe|final|cleanup\.(?:stop|processes|files|job))\.\z')) {
        $failure = $_.Exception.Message
    }
    [Console]::Error.WriteLine($failure)
    exit 1
}
