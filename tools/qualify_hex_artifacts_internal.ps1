function Get-HexCandidate([string]$Version) {
    # Release publish logs: 46347918963/141631650450 and 46340478673/141599346251.
    # Each row is a frozen Windows release artifact, in installer/exe/console order.
    switch -CaseSensitive ($Version) {
        'dev-1782' {
            $source = '0f5b97329592a8adcf970ae94d4b5f56ca3cf4ac'
            $run = 46347918963
            $rows = @(
                @(26710088, '3188084d83b556b9374f318b9a4156d7870141762e6fe6ae04414d67fbb3245e'),
                @(103257528, 'e33de704f098a655c8e2e76060cabff1e5fb33a178ceef89e66522f19b3ce267'),
                @(358328, '7275e3db34320bd24dcde90466215adcac7348f4d31974584d55a9e9614e6573'),
                @(23644760, 'dd56e96356dd545a5f903c1548470e5f3ed6aa5fc4a8e4af56e6290bcf3a3cbf'),
                @(80714680, '01b9090ca582d9922632b923eb1d5021569a36d097dea5c077d404e970c7820d'),
                @(343992, 'daa41fecee047ded9fcef9f0ae0f57e993dff5fac9646d590c291f3921b061d1')
            )
        }
        'dev-1779' {
            $source = 'e99f0046cae7a9bd46178426eafbca25fc0a3fbc'
            $run = 46340478673
            $rows = @(
                @(26742640, 'adc62a4386094a2bdb05469ad31a3bdfd151e00d01441354b10a008b42b33aab'),
                @(103287736, '67a1bcc552cce35b7aa566b3ecac0df4b883e71e25018d4fe8034630a88448ca'),
                @(358328, '28ec7eab1e2256035c76becad3027a0b77ffc6c33b83e14163efd48f9f226ca1'),
                @(23615352, '10d64b51262b88b148b48b8df74b8531ae3839ee4f6895f78db754e1edd08b1f'),
                @(80708536, '827b577ac33dab089b45cd50e665b383cf2186848d43d561ca7869ecf564d3d4'),
                @(343992, 'ce9339f4374b219464a9a55f68668933e53494b1ba4706ecee4a766de5af0dae')
            )
        }
        default { throw 'Unapproved Hex candidate.' }
    }
    $manifest = [ordered]@{
        version = "0.0.0-$Version"; source_commit = $source; protocol = 6
        signer = 'Anomaly Innovations, Inc https://anoma.ly/'
    }
    $index = 0
    foreach ($arch in 'windows_x86_64', 'windows_aarch64') {
        $target = [ordered]@{}
        foreach ($kind in 'installer', 'exe', 'console') {
            $bytes, $sha = $rows[$index++]
            $target[$kind] = [ordered]@{ bytes = $bytes; sha256 = $sha }
        }
        $target.installer_url = "https://anoma.ly/release/hex/files/$($target.installer.sha256)/HexSetup.exe"
        $manifest[$arch] = $target
    }
    @{ manifest = $manifest; publish_run = $run }
}

function Assert-HexManifest([System.Text.Json.JsonElement]$Actual, $Expected, [string]$Field) {
    if ($null -eq $Expected) {
        if ($Actual.ValueKind -ne 'Null') { throw "Invalid manifest null: $Field" }
    } elseif ($Expected -is [bool]) {
        $kind = if ($Expected) { 'True' } else { 'False' }
        if ($Actual.ValueKind -ne $kind) { throw "Invalid manifest Boolean: $Field" }
    } elseif ($Expected -is [array]) {
        if ($Actual.ValueKind -ne 'Array' -or $Actual.GetArrayLength() -ne $Expected.Length) {
            throw "Invalid manifest array: $Field"
        }
        $index = 0
        foreach ($value in $Actual.EnumerateArray()) {
            Assert-HexManifest $value $Expected[$index] "$Field[$index]"
            $index++
        }
    } elseif ($Expected -is [System.Collections.IDictionary]) {
        if ($Actual.ValueKind -ne 'Object') { throw "Invalid manifest object: $Field" }
        $keys = [Collections.Generic.HashSet[string]]::new([string[]]@($Expected.Keys), [StringComparer]::Ordinal)
        foreach ($property in $Actual.EnumerateObject()) {
            if (!$keys.Remove($property.Name)) {
                throw "Unexpected or duplicate property in manifest: $Field"
            }
            Assert-HexManifest $property.Value $Expected[$property.Name] "$Field.$($property.Name)"
        }
        if ($keys.Count -ne 0) { throw "Missing manifest property: $Field" }
    } elseif ($Expected -is [string]) {
        if ($Actual.ValueKind -ne 'String' -or ![string]::Equals($Actual.GetString(), $Expected)) {
            throw "Candidate manifest mismatch: $Field"
        }
    } else {
        [long]$number = 0
        if ($Actual.ValueKind -ne 'Number' -or !$Actual.TryGetInt64([ref]$number) -or $number -ne $Expected) {
            throw "Candidate manifest mismatch: $Field"
        }
    }
}

function Get-HexArtifacts($Manifest) {
    $names = [ordered]@{ installer = 'HexSetup.exe'; exe = 'hex.exe'; console = 'hex.com' }
    foreach ($arch in 'windows_x86_64', 'windows_aarch64') {
        foreach ($kind in $names.Keys) {
            $ref = $Manifest[$arch][$kind]
            [pscustomobject]@{
                target = $arch; kind = $kind; filename = $names[$kind]
                bytes = $ref.bytes; sha256 = $ref.sha256
                url = "https://anoma.ly/release/hex/files/$($ref.sha256)/$($names[$kind])"
            }
        }
    }
}

function Get-HexQualificationModelPin {
    $model = [ordered]@{
        target = 'hex_model'
        kind = 'gguf'
        id = 'parakeet_unified_en'
        filename = 'parakeet-unified-en-0.6b-Q8_0.gguf'
        bytes = 731357568L
        sha256 = '4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795'
        repository = 'handy-computer/parakeet-unified-en-0.6b-gguf'
        revision = '7e948f21b7bdbac698d3318db9d350f1096f3b6c'
    }
    $model.url = "https://huggingface.co/$($model.repository)/resolve/$($model.revision)/$($model.filename)"
    $model
}

function Test-HexQualificationModelPin($Artifact) {
    if (![string]::Equals($Artifact.target, 'hex_model', [StringComparison]::Ordinal) -or
        ![string]::Equals($Artifact.kind, 'gguf', [StringComparison]::Ordinal)) { return $false }
    $pin = Get-HexQualificationModelPin
    $size = $Artifact.bytes
    if (($size -isnot [int] -and $size -isnot [long]) -or $size -ne $pin.bytes) { return $false }
    foreach ($key in $pin.Keys) {
        if ($key -ceq 'bytes') { continue }
        $value = $Artifact.$key
        if ($value -isnot [string] -or ![string]::Equals($value, $pin[$key], [StringComparison]::Ordinal)) { return $false }
    }
    $true
}

function New-HexDownloadHandler([switch]$DisableCookies) {
    $handler = [Net.Http.HttpClientHandler]::new()
    $handler.AllowAutoRedirect = $false
    if ($DisableCookies) { $handler.UseCookies = $false }
    $handler
}

function New-HexDownloadClient([switch]$DisableCookies) {
    [Net.Http.HttpClient]::new((New-HexDownloadHandler -DisableCookies:$DisableCookies))
}

function Assert-HexCdnRedirectLocation([uri]$Location) {
    # Uri.UserInfo is empty even when the authority contains a bare @.
    if (!$Location -or !$Location.IsAbsoluteUri -or $Location.Scheme -cne 'https' -or
        !$Location.IsDefaultPort -or $Location.UserInfo -or $Location.Fragment -or
        $Location.OriginalString -match '^\s*https:[/\\]{2}[^/\\?#]*@') {
        throw 'Pinned download redirect target refused.'
    }
    $hostName = $Location.IdnHost
    if (![string]::Equals($hostName, 'cdn.hf.co', 'OrdinalIgnoreCase') -and
        !$hostName.EndsWith('.cdn.hf.co', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Pinned download redirect target refused.'
    }
}

function Assert-HexDownloadDeadline([Diagnostics.Stopwatch]$Clock, [int]$TimeoutMs, [Threading.CancellationToken]$Token) {
    if ($Token.IsCancellationRequested -or $Clock.ElapsedMilliseconds -ge $TimeoutMs) {
        throw [OperationCanceledException]::new('Hex download deadline expired.')
    }
}

function Open-HexDownloadStage([string]$Path, [bool]$Write, [Threading.CancellationToken]$Token) {
    $Token.ThrowIfCancellationRequested()
    if ($Write) { return [IO.FileStream]::new($Path, 'CreateNew', 'Write', 'None', 1, 'Asynchronous') }
    [IO.FileStream]::new($Path, 'Open', 'Read', 'Read', 65536, 'Asynchronous')
}

function Read-HexPinnedDownload($Artifact, [string]$Path, [scriptblock]$Send, [scriptblock]$Verify,
    [switch]$Keep, [ValidateRange(1, 600000)][int]$TimeoutMs = 120000,
    [Threading.CancellationToken]$CancellationToken = [Threading.CancellationToken]::None, [hashtable]$Diagnostic = @{},
    [switch]$AllowPinnedCdnRedirect) {
    $Diagnostic.predicate = 'pin_or_staging'
    $id = "$($Artifact.target).$($Artifact.kind)"
    $size = $Artifact.bytes
    $isPinnedModel = Test-HexQualificationModelPin $Artifact
    $isPublicSpeech = [string]::Equals($Artifact.target, 'public_speech', [StringComparison]::Ordinal) -and
        [string]::Equals($Artifact.kind, 'archive', [StringComparison]::Ordinal)
    if (($size -isnot [int] -and $size -isnot [long]) -or $size -lt 1 -or ($size -gt 512MB -and !$isPinnedModel)) {
        throw 'Require an integer download size from 1 byte through 512 MiB.'
    }
    if ($TimeoutMs -gt 120000 -and !$isPinnedModel) { throw 'Extended download deadline requires the exact frozen Hex model pin.' }
    $expectedSha = $Artifact.sha256
    if ($expectedSha -cnotmatch '\A[0-9a-f]{64}\z') { throw 'Require a pinned download SHA-256.' }
    $Diagnostic.predicate = 'url'
    $url = $Artifact.url
    [uri]$uri = $null
    if ($url -isnot [string] -or ![uri]::TryCreate($url, 'Absolute', [ref]$uri) -or
        $uri.Scheme -cne 'https' -or ![string]::Equals($uri.AbsoluteUri, $url, 'Ordinal') -or $uri.UserInfo -or $uri.Fragment) {
        throw 'Require a canonical exact HTTPS download URL.'
    }
    $request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::Get, $uri)
    $redirectRequest = $null
    $expectedUrl = $url
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $timeout = [Threading.CancellationTokenSource]::CreateLinkedTokenSource($CancellationToken, [Threading.CancellationToken]::None)
    $token = $timeout.Token
    $timeout.CancelAfter($TimeoutMs)
    $file = $null
    $owned = $ready = $false
    $retained = $false
    $verification = $null
    try {
        $Diagnostic.predicate = 'transport'
        Assert-HexDownloadDeadline $clock $TimeoutMs $timeout.Token
        $reply = & $Send $request $timeout.Token
        try {
            $Diagnostic.predicate = 'http_status'
            $Diagnostic.status = [int]$reply.StatusCode
            if ($AllowPinnedCdnRedirect -and ($isPublicSpeech -or $isPinnedModel) -and
                $Diagnostic.status -in 301, 302, 307, 308) {
                $Diagnostic.predicate = 'url'
                if (![string]::Equals($reply.RequestMessage.RequestUri.AbsoluteUri, $url, 'Ordinal')) {
                    throw 'Download redirect did not come from the pinned URL.'
                }
                $Diagnostic.predicate = 'redirect_host'
                $location = $reply.Headers.Location
                Assert-HexCdnRedirectLocation $location
                $expectedUrl = $location.AbsoluteUri
                $redirectRequest = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::Get, $location)
                $firstReply = $reply
                $reply = $null
                $firstReply.Dispose()
                $Diagnostic.predicate = 'transport'
                Assert-HexDownloadDeadline $clock $TimeoutMs $timeout.Token
                $reply = & $Send $redirectRequest $token
                $Diagnostic.predicate = 'http_status'
                $Diagnostic.status = [int]$reply.StatusCode
                if ($Diagnostic.status -ge 300 -and $Diagnostic.status -lt 400) {
                    $Diagnostic.predicate = 'redirect_count'
                    throw 'Pinned download exceeded its redirect limit.'
                }
            }
            if ($Diagnostic.status -ge 300 -and $Diagnostic.status -lt 400) { $Diagnostic.predicate = 'redirect_refused' }
            if ($Diagnostic.status -ne 200) {
                throw "$id requires HTTP 200 from its exact URL without redirects."
            }
            $Diagnostic.predicate = 'url'
            if (![string]::Equals($reply.RequestMessage.RequestUri.AbsoluteUri, $expectedUrl, 'Ordinal')) {
                throw "$id requires HTTP 200 from its exact URL without redirects."
            }
            $Diagnostic.predicate = 'size'
            $length = $reply.Content.Headers.ContentLength
            if ($null -ne $length -and $length -ne $size) { throw "$id Content-Length mismatch." }
            $Diagnostic.predicate = 'transport'
            $body = $reply.Content.ReadAsStreamAsync($timeout.Token).GetAwaiter().GetResult()
            $Diagnostic.predicate = 'pin_or_staging'
            $file = Open-HexDownloadStage $path $true $token
            $owned = $true
            $hash = [Security.Cryptography.IncrementalHash]::CreateHash('SHA256')
            try {
                $buffer = [byte[]]::new(65536)
                while ($true) {
                    $limit = [int][Math]::Min($buffer.Length, $size - $file.Length + 1)
                    $Diagnostic.predicate = 'transport'
                    $read = $body.ReadAsync($buffer, 0, $limit, $timeout.Token).GetAwaiter().GetResult()
                    if ($read -eq 0) { break }
                    $Diagnostic.predicate = 'size'
                    if ($file.Length + $read -gt $size) { throw "$id body is larger than expected." }
                    $Diagnostic.predicate = 'transport'
                    Assert-HexDownloadDeadline $clock $TimeoutMs $token
                    $Diagnostic.predicate = 'pin_or_staging'
                    $null = $file.WriteAsync($buffer, 0, $read, $token).GetAwaiter().GetResult()
                    $hash.AppendData($buffer, 0, $read)
                }
                $Diagnostic.predicate = 'size'
                if ($file.Length -ne $size) { throw "$id body is truncated." }
                $Diagnostic.predicate = 'pin_or_staging'
                $sha = [Convert]::ToHexString($hash.GetHashAndReset()).ToLowerInvariant()
            } finally { $hash.Dispose() }
            $Diagnostic.predicate = 'transport'
            Assert-HexDownloadDeadline $clock $TimeoutMs $timeout.Token
            $Diagnostic.predicate = 'digest'
            if ($sha -cne $expectedSha) { throw "$id SHA-256 mismatch." }
            $Diagnostic.predicate = 'retention'
            $null = $file.FlushAsync($token).GetAwaiter().GetResult()
            $writer = $file
            $file = $null
            $writer.Dispose()
            $file = Open-HexDownloadStage $path $false $token
            if ($file.Length -ne $size) { throw "$id staged size changed before verification." }
            $digest = [Security.Cryptography.SHA256]::Create()
            try { $stagedSha = [Convert]::ToHexString($digest.ComputeHashAsync($file, $timeout.Token).GetAwaiter().GetResult()) }
            finally { $digest.Dispose() }
            if ($stagedSha -ine $sha) { throw "$id staged SHA-256 changed before verification." }
            Assert-HexDownloadDeadline $clock $TimeoutMs $timeout.Token
            if ($Verify) { $verification = & $Verify $path $timeout.Token }
        } finally { if ($null -ne $reply) { $reply.Dispose() } }
        $ready = $true
    } finally {
        try {
            try {
                try { if ($null -ne $file) { $file.Dispose() } }
                finally {
                    try { if ($null -ne $redirectRequest) { $redirectRequest.Dispose() } }
                    finally { $request.Dispose() }
                }
                if ($ready -and !$Keep) {
                    [IO.File]::Delete($path)
                    $owned = $false
                }
            } finally { $timeout.Dispose() }
            if ($ready) {
                Assert-HexDownloadDeadline $clock $TimeoutMs $token
                $CancellationToken.ThrowIfCancellationRequested()
                $retained = $Keep.IsPresent
            }
        } finally {
            if ($owned -and !$retained) { [IO.File]::Delete($path) }
        }
    }
    $verification
}

function Invoke-HexVerificationWorker([Diagnostics.ProcessStartInfo]$Start, [Threading.CancellationToken]$Token, [switch]$PortableFixture) {
    try {
        $Token.ThrowIfCancellationRequested()
        . (Join-Path $PSScriptRoot 'hex_proof_worker.ps1')
        (Invoke-HexProofWorker $Start ([int]::MaxValue) 1MB 64KB $Token -PortableFixture:$PortableFixture).Output
    } catch {
        $cause = $_.Exception.GetBaseException()
        if ($cause -is [OperationCanceledException]) { throw $cause }
        throw 'Hex signature worker failed.'
    }
}

function Read-HexAuthenticode([string]$Path, [Threading.CancellationToken]$Token) {
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $worker = Join-Path $PSScriptRoot 'qualify_hex_artifact_signature.ps1'
    foreach ($arg in '-NoProfile', '-NonInteractive', '-File', $worker, $Path) { $start.ArgumentList.Add($arg) }
    Invoke-HexVerificationWorker $start $Token | ConvertFrom-Json -ErrorAction Stop
}

function Read-HexArtifactSignature([string]$Path, [string]$Signer, $Artifact, [scriptblock]$ReadSignature,
    [Threading.CancellationToken]$Token) {
    $signature = & $ReadSignature $Path $Token
    if ($signature.status -cne 'Valid' -or ![string]::Equals($signature.signer, $Signer) -or $signature.timestamped -ne $true) {
        throw "$($Artifact.target).$($Artifact.kind) requires a valid, timestamped signature from the expected signer."
    }
    $signature
}

function Read-HexArtifact($Artifact, [string]$Signer, [string]$Folder, [scriptblock]$Send, [scriptblock]$ReadSignature) {
    $path = Join-Path $Folder "$($Artifact.target).$($Artifact.kind).$($Artifact.filename)"
    Read-HexPinnedDownload $Artifact $path $Send {
        param($path, $token)
        [ordered]@{
            target = $Artifact.target; kind = $Artifact.kind; url = $Artifact.url
            bytes = $Artifact.bytes; sha256 = $Artifact.sha256
            signature = Read-HexArtifactSignature $path $Signer $Artifact $ReadSignature $token
        }
    }
}

function Resolve-HexDirectory([IO.DirectoryInfo]$Directory) {
    if (!$Directory.Exists) { throw 'Expected an existing staging or protected directory.' }
    if (!$Directory.Parent) { return $Directory }
    $parent = Resolve-HexDirectory $Directory.Parent
    $entry = [IO.DirectoryInfo]::new((Join-Path $parent.FullName $Directory.Name))
    $link = $entry.ResolveLinkTarget($true)
    if ($link) { return Resolve-HexDirectory $link }
    $entry
}

function Get-HexStageRoot([string]$Root) {
    if (!$Root) { throw 'Provide a runner-owned staging directory.' }
    $resolved = Resolve-HexDirectory ([IO.DirectoryInfo]::new($Root))
    $blocked = @((Split-Path $PSScriptRoot), $HOME)
    if ($IsWindows) {
        $blocked += @([Environment]::GetFolderPath('ApplicationData'), [Environment]::GetFolderPath('LocalApplicationData'))
    }
    $comparison = if ($IsWindows) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal }
    foreach ($path in $blocked) {
        if (!$path -or ![IO.Directory]::Exists($path)) { continue }
        $protected = Resolve-HexDirectory ([IO.DirectoryInfo]::new($path))
        for ($parent = $resolved; $parent; $parent = $parent.Parent) {
            if ([string]::Equals($parent.FullName, $protected.FullName, $comparison)) {
                throw 'Staging must be outside the checkout and protected user directories.'
            }
        }
    }
    $resolved.FullName
}

function Invoke-HexArtifactQualification([string]$ManifestJson, $Candidate, [scriptblock]$Send, [scriptblock]$ReadSignature, [string]$StageRoot) {
    $expected = $Candidate.manifest
    $json = [System.Text.Json.JsonDocument]::Parse($ManifestJson)
    try { Assert-HexManifest $json.RootElement $expected 'manifest' }
    finally { $json.Dispose() }

    $folder = Join-Path (Get-HexStageRoot $StageRoot) ("hex-qualification-" + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $folder
    try {
        $artifacts = @(foreach ($artifact in Get-HexArtifacts $expected) {
            Read-HexArtifact $artifact $expected.signer $folder $Send $ReadSignature
        })
        [ordered]@{
            version = $expected.version; source_commit = $expected.source_commit
            publish_run = $Candidate.publish_run; protocol = $expected.protocol
            artifacts = $artifacts
        }
    } finally { [IO.Directory]::Delete($folder) }
}
