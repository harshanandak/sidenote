#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'qualify_hex_artifacts.ps1')

# Give every target different synthetic bytes, including targets with the same filename.
$fixturePin = Get-HexCandidate 'dev-1782'
$manifest = $fixturePin.manifest
$contents = @{}
foreach ($item in Get-HexArtifacts $manifest) {
    $id = "$($item.target).$($item.kind)"
    $body = [Text.Encoding]::UTF8.GetBytes("Synthetic artifact $id")
    $artifact = $manifest[$item.target][$item.kind]
    $artifact.bytes = $body.Length
    $artifact.sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($body)).ToLowerInvariant()
    $contents[$id] = $body
    if ($item.kind -eq 'installer') {
        $manifest[$item.target].installer_url = "https://anoma.ly/release/hex/files/$($artifact.sha256)/HexSetup.exe"
    }
}
$artifacts = @(Get-HexArtifacts $manifest)
$manifestJson = $manifest | ConvertTo-Json -Depth 8
$responses = @{}
foreach ($item in $artifacts) { $responses[$item.url] = "$($item.target).$($item.kind)" }

function Invoke-Fixture {
    param(
        [string]$Json = $manifestJson,
        [string]$Fault,
        [string]$Target,
        [string]$ExpectedError,
        [int]$ExpectedRequests = 6
    )
    $calls = [Collections.Generic.List[string]]::new()
    $evidence = [Collections.Generic.List[object]]::new()
    $errorText = $null
    try {
        Invoke-HexArtifactQualification $Json $fixturePin {
            param($request, $token)
            $url = $request.RequestUri.AbsoluteUri
            if ($request.Method.Method -cne 'GET' -or !$responses.ContainsKey($url)) {
                throw 'Unexpected fake request.'
            }
            $id = $responses[$url]
            $calls.Add($id)
            [byte[]]$bytes = $contents[$id].Clone()
            $length = $bytes.Length
            $reply = [Net.Http.HttpResponseMessage]::new([Net.HttpStatusCode]::OK)
            $reply.RequestMessage = $request
            if ($id -ceq $Target) {
                switch ($Fault) {
                    'size' { $length++ }
                    'hash' { $bytes[0] = $bytes[0] -bxor 1 }
                    'redirect' {
                        $reply.StatusCode = [Net.HttpStatusCode]::Found
                        $reply.Headers.Location = [uri]'https://example.invalid/redirect'
                    }
                    'truncated' { $bytes = $bytes[0..($bytes.Length - 2)] }
                    'larger' { $bytes += [byte]0 }
                }
            }
            $reply.Content = [Net.Http.ByteArrayContent]::new($bytes)
            $reply.Content.Headers.ContentLength = $length
            $reply
        } {
            param($path)
            $id = $calls[$calls.Count - 1]
            if ([IO.Path]::GetFileName($path) -cnotlike "$id.*") { throw 'Signer received the wrong fake artifact.' }
            @{
                status = 'Valid'; timestamped = $true
                signer = if ($id -ceq $Target -and $Fault -eq 'signer') { 'Unexpected signer' } else { $manifest.signer }
            }
        } | ForEach-Object { $evidence.Add($_) }
    } catch { $errorText = $_.Exception.Message }
    if ($calls.Count -ne $ExpectedRequests) { throw "Expected $ExpectedRequests fake GETs, got $($calls.Count): $errorText" }
    if ($ExpectedError) {
        if ($errorText -cne $ExpectedError -or $evidence.Count -ne 0) {
            throw "Expected refusal '$ExpectedError' with no evidence, got '$errorText'."
        }
        return
    }
    if ($errorText -or $evidence.Count -ne 1) { throw "Expected one qualification record: $errorText" }
    $evidence[0]
}

$result = Invoke-Fixture
if ($result.version -cne $manifest.version -or $result.source_commit -cne $manifest.source_commit -or
    $result.publish_run -ne 46347918963 -or $result.protocol -ne 6 -or $result.artifacts.Count -ne 6) {
    throw 'Evidence does not bind the expected candidate and six artifacts.'
}
for ($i = 0; $i -lt $artifacts.Count; $i++) {
    $item = $artifacts[$i]
    $observed = $result.artifacts[$i]
    $id = "$($item.target).$($item.kind)"
    if ($observed.target -cne $item.target -or $observed.kind -cne $item.kind -or
        $observed.url -cne $item.url -or $observed.bytes -ne $contents[$id].Length -or
        $observed.sha256 -cne $item.sha256 -or $observed.signature.signer -cne $manifest.signer) {
        throw "Incorrect evidence for $id."
    }
    Invoke-Fixture -Fault size -Target $id -ExpectedError "$id Content-Length mismatch." -ExpectedRequests ($i + 1)
    Invoke-Fixture -Fault hash -Target $id -ExpectedError "$id SHA-256 mismatch." -ExpectedRequests ($i + 1)
    foreach ($field in 'bytes', 'sha256') {
        $changed = $manifestJson | ConvertFrom-Json -AsHashtable
        $changed[$item.target][$item.kind][$field] = if ($field -eq 'bytes') { $item.bytes + 1 } else { 'a' * 64 }
        Invoke-Fixture -Json ($changed | ConvertTo-Json -Depth 8) -ExpectedError "Candidate manifest mismatch: manifest.$id.$field" -ExpectedRequests 0
    }
}

foreach ($field in 'version', 'source_commit') {
    $changed = $manifestJson | ConvertFrom-Json -AsHashtable
    $changed[$field] = 'not approved'
    Invoke-Fixture -Json ($changed | ConvertTo-Json -Depth 8) -ExpectedError "Candidate manifest mismatch: manifest.$field" -ExpectedRequests 0
}
$missing = $manifestJson | ConvertFrom-Json -AsHashtable
$missing.Remove('windows_aarch64')
Invoke-Fixture -Json ($missing | ConvertTo-Json -Depth 8) -ExpectedError 'Missing manifest property: manifest' -ExpectedRequests 0
$duplicate = '{"version":"ignored",' + $manifestJson.TrimStart().Substring(1)
Invoke-Fixture -Json $duplicate -ExpectedError 'Candidate manifest mismatch: manifest.version' -ExpectedRequests 0
$duplicate = '{"protocol":6,' + $manifestJson.TrimStart().Substring(1)
Invoke-Fixture -Json $duplicate -ExpectedError 'Unexpected or duplicate property in manifest: manifest' -ExpectedRequests 0

$first = 'windows_x86_64.installer'
Invoke-Fixture -Fault redirect -Target $first -ExpectedError "$first requires HTTP 200 from its exact URL without redirects." -ExpectedRequests 1
Invoke-Fixture -Fault truncated -Target $first -ExpectedError "$first body is truncated." -ExpectedRequests 1
Invoke-Fixture -Fault larger -Target $first -ExpectedError "$first body is larger than expected." -ExpectedRequests 1
$last = 'windows_aarch64.console'
Invoke-Fixture -Fault signer -Target $last -ExpectedError "$last requires a valid, timestamped signature from the expected signer."

$fallback = Get-HexCandidate 'dev-1779'
Invoke-Fixture -Json ($fallback.manifest | ConvertTo-Json -Depth 8) -ExpectedError 'Candidate manifest mismatch: manifest.version' -ExpectedRequests 0
foreach ($arch in 'windows_x86_64', 'windows_aarch64') {
    $fallback.manifest[$arch] = $manifest[$arch]
}
$fixturePin = $fallback
$result = Invoke-Fixture -Json ($fallback.manifest | ConvertTo-Json -Depth 8)
if ($result.version -cne '0.0.0-dev-1779' -or $result.publish_run -ne 46340478673 -or $result.artifacts.Count -ne 6) {
    throw 'Evidence does not bind the explicitly selected fallback.'
}
Write-Output 'Hex artifact qualification self-test passed.'
