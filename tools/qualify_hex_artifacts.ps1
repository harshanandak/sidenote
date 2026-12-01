#Requires -Version 7.2
param(
    [ValidateSet('dev-1782', 'dev-1779')][string]$Candidate = 'dev-1782',
    [string]$ManifestPath,
    [string]$StageRoot = $env:RUNNER_TEMP
)

if ($MyInvocation.InvocationName -eq '.') { throw 'Run the qualification tool with -File.' }
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Live Hex signature verification requires hosted Windows.' }
. (Join-Path $PSScriptRoot 'qualify_hex_artifacts_internal.ps1')
$approved = Get-HexCandidate $Candidate
$manifestJson = if ($ManifestPath) { Get-Content -Raw -LiteralPath $ManifestPath }
else { $approved.manifest | ConvertTo-Json -Depth 8 }
$client = New-HexDownloadClient
try {
    Invoke-HexArtifactQualification $manifestJson $approved {
        param($request, $token)
        $client.SendAsync($request, [Net.Http.HttpCompletionOption]::ResponseHeadersRead, $token).GetAwaiter().GetResult()
    } ${function:Read-HexAuthenticode} $StageRoot | ConvertTo-Json -Depth 8
} finally { $client.Dispose() }
