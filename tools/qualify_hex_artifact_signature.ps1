#Requires -Version 7.2
param([Parameter(Mandatory)][string]$Path)

$ErrorActionPreference = 'Stop'
$signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $Path
$signer = if ($signature.SignerCertificate) { $signature.SignerCertificate.GetNameInfo('SimpleName', $false) }
@{
    status = [string]$signature.Status
    signer = $signer
    timestamped = $null -ne $signature.TimeStamperCertificate
} | ConvertTo-Json -Compress
