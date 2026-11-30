#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_qualification_inputs.ps1')
. (Join-Path $PSScriptRoot 'hex_qualification_fixture_helpers.ps1')

function Assert-QualificationFilesRefused([string]$Name, [string]$Expected, [scriptblock]$Action) {
    $emitted = [Collections.Generic.List[object]]::new()
    try { & $Action | ForEach-Object { $emitted.Add($_) } }
    catch {
        if ($emitted.Count -ne 0 -or $_.Exception.Message -cnotmatch $Expected) {
            throw "FAIL qualification.files.$Name (wrong refusal or unexpected output): $_"
        }
        return "ok qualification.files.$Name"
    }
    throw "FAIL qualification.files.$Name (accepted)"
}

function Write-QualificationFixture([string]$Name, [string]$Content) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($Content)
    [IO.File]::WriteAllBytes((Join-Path $fixtureStage $Name), $bytes)
    Get-QualificationFixtureIdentity $bytes
}

$source = 'a' * 40
$pins = Get-HexQualificationPins
$pins.mode = 'prepare'
$pins.sidenote = @{ source_commit = $source }
$prepare = $pins | ConvertTo-Json -Depth 8

$fixtureRoot = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid().ToString('N')))).FullName
$fixtureParent = [IO.Directory]::CreateDirectory((Join-Path $fixtureRoot 'regular')).FullName
$fixtureStage = [IO.Directory]::CreateDirectory((Join-Path $fixtureParent 'stage')).FullName
$downloadPath = Join-Path $fixtureStage 'synthetic'
$sampleBytes = [Text.Encoding]::UTF8.GetBytes('sample')
$fixtureArtifact = Get-QualificationFixtureIdentity $sampleBytes
$fixtureArtifact.target = 'fixture'
$fixtureArtifact.kind = 'bytes'
$fixtureArtifact.url = 'https://example.invalid/frozen'
try {
    Assert-QualificationFilesRefused missing_file 'Missing qualification file: HexSetup.exe' {
        Assert-HexQualificationInputs $prepare 'prepare' $source $fixtureStage
    }
    $sendFixtureReply = {
        param($request, $token)
        if ($request.RequestUri.AbsoluteUri -cne $fixtureArtifact.url -or !$token.CanBeCanceled) { throw 'Invalid request fixture.' }
        if ($fixtureFault -eq 'timeout') {
            if (!$token.WaitHandle.WaitOne(1000)) { throw 'Download timer did not fire.' }
            $token.ThrowIfCancellationRequested()
        }
        [byte[]]$responseBytes = if ($fixtureFault -eq 'hash') { [Text.Encoding]::UTF8.GetBytes('change') } else { $sampleBytes }
        $reply = New-QualificationFixtureReply $request $responseBytes
        switch ($fixtureFault) {
            'redirect' { $reply.StatusCode = [Net.HttpStatusCode]::Found; $reply.Headers.Location = [uri]'https://example.invalid/other' }
            'wrong_url' { $request.RequestUri = [uri]'https://example.invalid/other' }
            'size' { $reply.Content.Headers.ContentLength = $fixtureArtifact.bytes + 1 }
        }
        $reply
    }
    foreach ($case in @(
        @('redirect', 'exact URL'), @('wrong_url', 'exact URL'), @('size', 'Content-Length mismatch'),
        @('hash', 'SHA-256 mismatch'), @('timeout', 'canceled')
    )) {
        $fixtureFault, $reason = $case
        $deadline = if ($fixtureFault -eq 'timeout') { 250 } else { 120000 }
        Assert-QualificationFilesRefused "download_$fixtureFault" $reason {
            Read-HexPinnedDownload $fixtureArtifact $downloadPath $sendFixtureReply {
                throw 'Unverified content reached its consumer.'
            } -Keep -TimeoutMs $deadline
        }
        if ([IO.File]::Exists($downloadPath)) { throw "FAIL qualification.files.download_$fixtureFault (partial file retained)" }
    }
    $fixtureFault = ''
    Read-HexPinnedDownload $fixtureArtifact $downloadPath $sendFixtureReply -Keep
    Assert-HexQualificationFile $fixtureStage 'synthetic' $fixtureArtifact
    [IO.File]::WriteAllText($downloadPath, 'too long')
    Assert-QualificationFilesRefused file_size 'Qualification file size mismatch' {
        Assert-HexQualificationFile $fixtureStage 'synthetic' $fixtureArtifact
    }
    [IO.File]::WriteAllText($downloadPath, 'change')
    Assert-QualificationFilesRefused file_hash 'Qualification file SHA-256 mismatch' {
        Assert-HexQualificationFile $fixtureStage 'synthetic' $fixtureArtifact
    }

    $fixtureCandidate = Get-HexCandidate 'dev-1782'
    $fixtureSigner = 'Synthetic signer'
    $fixtureCandidate.manifest.signer = $fixtureSigner
    $fixtureCandidate.manifest.windows_x86_64.installer = Get-QualificationFixtureIdentity $sampleBytes
    $installerUrl = "https://anoma.ly/release/hex/files/$($fixtureArtifact.sha256)/HexSetup.exe"
    $fixtureCandidate.manifest.windows_x86_64.installer_url = $installerUrl
    $installerPath = Join-Path $fixtureStage 'HexSetup.exe'
    $archiveName = 'fleurs-en-us-test.tar.gz'
    $archivePath = Join-Path $fixtureStage $archiveName
    $speechUrl = $pins.public_speech.archive_url
    $fixtureModel = Get-HexQualificationModelPin
    if ($fixtureModel.filename -cne 'parakeet-unified-en-0.6b-Q8_0.gguf') { throw 'Unexpected model filename for the adapter fixture.' }
    $fixtureModel.bytes = $fixtureArtifact.bytes
    $fixtureModel.sha256 = $fixtureArtifact.sha256
    $modelPath = Join-Path $fixtureStage $fixtureModel.filename
    $requestUrls = @($installerUrl, $speechUrl, $speechUrl, $installerUrl)
    $adapterTrace = @{ Requests = 0; Signatures = 0; Token = $null; ResponseBytes = $sampleBytes; Diagnostic = '' }
    $adapterClient = [pscustomobject]@{ Disposals = 0; DisposeFault = ''; RetainedBeforeDisposal = $false }
    $replyFactory = ${function:New-QualificationFixtureReply}
    $readFixturePins = ${function:Get-HexQualificationPins}
    $openFixtureStage = ${function:Open-HexDownloadStage}
    $adapterSend = {
        param($request, $option, $token)
        $expectedUrl = if ($adapterTrace.Diagnostic) { $speechUrl } else { $requestUrls[$adapterTrace.Requests] }
        if ($request.Method.Method -cne 'GET' -or $option -ne [Net.Http.HttpCompletionOption]::ResponseHeadersRead -or
            !$token.CanBeCanceled -or $request.RequestUri.AbsoluteUri -cne $expectedUrl) {
            throw 'Unexpected adapter request.'
        }
        $adapterTrace.Requests++
        $adapterTrace.Token = $token
        if ($adapterTrace.Diagnostic -ceq 'transport') { throw 'hex-proof-output-canary' }
        $completion = [Threading.Tasks.TaskCompletionSource[Net.Http.HttpResponseMessage]]::new()
        $reply = & $replyFactory $request $adapterTrace.ResponseBytes
        switch ($adapterTrace.Diagnostic) {
            url { $reply.RequestMessage.RequestUri = [uri]'https://example.invalid/different' }
            http_status { $reply.StatusCode = [Net.HttpStatusCode]::ServiceUnavailable; $reply.ReasonPhrase = 'hex-proof-output-canary' }
            http_unknown { $reply.Dispose(); $reply = $null }
            redirect_refused {
                $reply.StatusCode = [Net.HttpStatusCode]::SeeOther
                $reply.Headers.Location = [uri]'https://cdn.hf.co/archive'
            }
            size { $reply.Content.Headers.ContentLength = $adapterTrace.ResponseBytes.Length + 1 }
        }
        $completion.SetResult($reply)
        $completion.Task
    }.GetNewClosure()
    $adapterClient | Add-Member -MemberType ScriptMethod -Name SendAsync -Value $adapterSend
    $adapterClient | Add-Member -MemberType ScriptMethod -Name Dispose -Value {
        $this.Disposals++
        if ($this.DisposeFault) {
            $this.RetainedBeforeDisposal = [IO.File]::Exists($this.DisposeFault)
            throw 'hex-proof-path-canary'
        }
    }
    $overrides = @{
        'New-HexDownloadClient' = {
            param([switch]$DisableCookies)
            $adapterTrace.CookiesDisabled = $DisableCookies.IsPresent
            $adapterClient
        }
        'Get-HexCandidate' = {
            param($version)
            if ($version -cne 'dev-1782') { throw 'Unexpected installer candidate.' }
            $fixtureCandidate
        }
        'Get-HexQualificationPins' = {
            $pinSet = & $readFixturePins
            $pinSet.public_speech.archive_bytes = $fixtureArtifact.bytes
            $pinSet.public_speech.archive_sha256 = $fixtureArtifact.sha256
            if ($adapterTrace.Diagnostic -ceq 'pin_or_staging') { $pinSet.public_speech.archive_bytes = 0 }
            $pinSet
        }
        'Get-HexQualificationModelPin' = { $fixtureModel }
        'Open-HexDownloadStage' = {
            param($stageFile, $writeStage, $stageToken)
            if (!$writeStage -and $adapterTrace.Diagnostic -ceq 'retention') {
                $adapterTrace.RereadReached = [IO.File]::Exists($stageFile)
                throw 'hex-proof-path-canary'
            }
            & $openFixtureStage $stageFile $writeStage $stageToken
        }
        'Read-HexAuthenticode' = {
            param($verificationPath, $verificationToken)
            if ($verificationPath -cne $installerPath -or $verificationToken -ne $adapterTrace.Token) {
                throw 'Unexpected installer verification path or cancellation token.'
            }
            Assert-HexQualificationFile $fixtureStage 'HexSetup.exe' $fixtureArtifact
            $adapterTrace.Signatures++
            @{ status = 'Valid'; signer = $fixtureSigner; timestamped = $true }
        }
    }
    $originalFunctions = @{}
    $handler = New-HexDownloadHandler -DisableCookies
    try {
        if ($handler.AllowAutoRedirect -or $handler.UseCookies) { throw 'CDN handler must disable automatic redirects and cookies.' }
    } finally { $handler.Dispose() }
    try {
        foreach ($functionName in $overrides.Keys) {
            $functionPath = "Function:$functionName"
            $originalFunctions[$functionPath] = (Get-Item -LiteralPath $functionPath).ScriptBlock
            Set-Item -LiteralPath $functionPath -Value $overrides[$functionName]
        }
        $savedInstaller = Save-HexQualificationInstaller $fixtureStage
        if ($savedInstaller -cne $installerPath -or $adapterTrace.Signatures -ne 1) {
            throw 'Installer adapter did not return its verified path.'
        }
        Assert-HexQualificationFile $fixtureStage 'HexSetup.exe' $fixtureArtifact
        'ok qualification.files.adapter_installer_retained'
        [IO.File]::Delete($installerPath)

        $savedArchive = Save-HexQualificationPublicArchive $fixtureStage
        if ($savedArchive -cne $archivePath -or $adapterTrace.Signatures -ne 1) {
            throw 'Archive adapter returned an unexpected path or invoked the signer.'
        }
        Assert-HexQualificationFile $fixtureStage $archiveName $fixtureArtifact
        'ok qualification.files.adapter_archive_retained'
        [IO.File]::Delete($archivePath)

        $changedBytes = [Text.Encoding]::UTF8.GetBytes('change')
        $replacementArchive = Get-QualificationFixtureIdentity $changedBytes
        Assert-QualificationFilesRefused archive_single_positional_override 'positional parameter' {
            Save-HexQualificationPublicArchive $fixtureStage ($fixtureArtifact.bytes + 1)
        }
        Assert-QualificationFilesRefused archive_positional_override 'positional parameter' {
            Save-HexQualificationPublicArchive $fixtureStage $replacementArchive.bytes $replacementArchive.sha256
        }
        foreach ($override in @(@{ Bytes = $replacementArchive.bytes }, @{ Sha256 = $replacementArchive.sha256 })) {
            $parameter = @($override.Keys)[0]
            Assert-QualificationFilesRefused "archive_named_override_$parameter" "parameter name '$parameter'" {
                Save-HexQualificationPublicArchive -StageRoot $fixtureStage @override
            }
        }
        $replacementRecord = Get-HexQualificationPins
        $replacementRecord.mode = 'prepare'
        $replacementRecord.sidenote = @{ source_commit = $source }
        $replacementRecord.public_speech.archive_bytes = $replacementArchive.bytes
        $replacementRecord.public_speech.archive_sha256 = $replacementArchive.sha256
        Assert-QualificationFilesRefused archive_replacement_pin 'qualification.public_speech.archive_sha256' {
            Read-HexQualificationContract ($replacementRecord | ConvertTo-Json -Depth 8) 'prepare' $source
        }
        $adapterTrace.ResponseBytes = $changedBytes
        Assert-QualificationFilesRefused adapter_archive_wrong_body '\AHex archive acquisition failed: digest\.\z' {
            Save-HexQualificationPublicArchive $fixtureStage
        }
        if ([IO.File]::Exists($archivePath)) { throw 'Archive adapter retained bytes that failed the frozen digest.' }
        $adapterTrace.ResponseBytes = $sampleBytes

        $fixtureSigner = 'Unexpected signer'
        Assert-QualificationFilesRefused adapter_signer_refusal 'requires a valid, timestamped signature from the expected signer' {
            Save-HexQualificationInstaller $fixtureStage
        }
        if ([IO.File]::Exists($installerPath) -or $adapterTrace.Requests -ne 4 -or
            $adapterTrace.Signatures -ne 2 -or $adapterClient.Disposals -ne 4) {
            throw 'Adapter requests, signer callbacks or refusal cleanup did not match.'
        }

        $diagnostics = [ordered]@{
            pin_or_staging = 'pin_or_staging'; url = 'url'; transport = 'transport'
            http_status = 'http_status (503)'; http_unknown = 'http_status (unknown)'; redirect_refused = 'redirect_refused (303)'
            size = 'size'; digest = 'digest'; retention = 'retention'
        }
        foreach ($name in $diagnostics.Keys) {
            $adapterTrace.Diagnostic = $name
            $adapterTrace.ResponseBytes = if ($name -ceq 'digest') { $changedBytes } else { $sampleBytes }
            $before = $adapterTrace.Requests
            $expected = '\A' + [regex]::Escape("Hex archive acquisition failed: $($diagnostics[$name]).") + '\z'
            Assert-QualificationFilesRefused "archive_diagnostic_$name" $expected { Save-HexQualificationPublicArchive $fixtureStage }
            if ([IO.File]::Exists($archivePath) -or $adapterTrace.Requests -ne ($before + [int]($name -cne 'pin_or_staging'))) {
                throw "Archive diagnostic $name did not exercise the expected request and cleanup."
            }
        }
        $adapterTrace.Diagnostic = ''
        $cdn = [uri]'https://Us.AWS.CDN.HF.Co/archive?fixture=hex-proof-path-canary'
        $rootCdn = [uri]'https://cdn.hf.co/archive?fixture=hex-proof-path-canary'
        $redirectTrace = @{ Sent = [Collections.Generic.List[string]]::new(); PathCanary = 'C:\hex-proof-path-canary\model.gguf' }
        $sendRedirectFixture = {
            param($request, $option, $token)
            $redirectTrace.Sent.Add($request.RequestUri.AbsoluteUri)
            $first = $redirectTrace.Sent.Count -eq 1
            $replyUrl = if ($first) { $redirectTrace.Source } else { $redirectTrace.Location.AbsoluteUri }
            if ($request.Method.Method -cne 'GET' -or $request.Headers.GetEnumerator().MoveNext() -or
                $option -ne [Net.Http.HttpCompletionOption]::ResponseHeadersRead -or !$token.CanBeCanceled -or
                $request.RequestUri.AbsoluteUri -cne $replyUrl -or $redirectTrace.Sent.Count -gt 2) {
                throw 'Unexpected redirect fixture request.'
            }
            if ($first) {
                $redirectTrace.Token = $token
                $redirectTrace.FirstRequest = $request
            } elseif (!$token.Equals($redirectTrace.Token) -or [object]::ReferenceEquals($request, $redirectTrace.FirstRequest)) {
                throw 'Redirect did not use a fresh request with the original deadline token.'
            }
            if (!$first -and $redirectTrace.Name -ceq 'transport_canary') {
                throw "hex-proof-output-canary: $($request.RequestUri.AbsoluteUri) $($redirectTrace.PathCanary)"
            }
            $bytes = if ($first -or $redirectTrace.Name -ceq 'final_size') { [byte[]]@(1) } elseif ($redirectTrace.Name -ceq 'final_digest') {
                $changedBytes
            } else { $sampleBytes }
            $reply = & $replyFactory $request $bytes
            if ($first) {
                $reply.StatusCode = [Net.HttpStatusCode]$redirectTrace.Status
                $reply.Headers.Location = $redirectTrace.Location
                if ($redirectTrace.Name -ceq 'wrong_source') { $reply.RequestMessage.RequestUri = $cdn }
            } elseif ($redirectTrace.Name -ceq 'second_redirect') {
                $reply.StatusCode = [Net.HttpStatusCode]::Found
                $reply.Headers.Location = $rootCdn
            } elseif ($redirectTrace.Name -ceq 'wrong_final') {
                $reply.RequestMessage.RequestUri = $rootCdn
            } elseif ($redirectTrace.Name -ceq 'final_status') {
                $reply.StatusCode = [Net.HttpStatusCode]::ServiceUnavailable
                $reply.ReasonPhrase = 'hex-proof-output-canary'
            } elseif ($redirectTrace.Name -ceq 'final_partial') {
                $reply.StatusCode = [Net.HttpStatusCode]::PartialContent
            }
            $completion = [Threading.Tasks.TaskCompletionSource[Net.Http.HttpResponseMessage]]::new()
            $completion.SetResult($reply)
            $completion.Task
        }.GetNewClosure()
        $adapterClient | Add-Member -MemberType ScriptMethod -Name SendAsync -Value $sendRedirectFixture -Force
        $redirectCases = @(
            @('one_hop_301', 301, $rootCdn, '', 2),
            @('one_hop_302', 302, $cdn, '', 2),
            @('one_hop_307', 307, $cdn, '', 2),
            @('one_hop_308', 308, $cdn, '', 2),
            @('second_redirect', 302, $cdn, 'redirect_count', 2),
            @('http', 302, [uri]'http://cdn.hf.co/archive', 'redirect_host', 1),
            @('suffix_attack', 302, [uri]'https://cdn.hf.co.evil.example/archive', 'redirect_host', 1),
            @('prefix_attack', 302, [uri]'https://evilcdn.hf.co/archive', 'redirect_host', 1),
            @('userinfo', 302, [uri]'https://fixture@cdn.hf.co/archive', 'redirect_host', 1),
            @('empty_userinfo', 302, [uri]'https://@cdn.hf.co/archive', 'redirect_host', 1),
            @('missing_location', 302, $null, 'redirect_host', 1),
            @('relative', 302, [uri]::new('/archive', [UriKind]::Relative), 'redirect_host', 1),
            @('port', 302, [uri]'https://cdn.hf.co:444/archive', 'redirect_host', 1),
            @('fragment', 302, [uri]'https://cdn.hf.co/archive#fixture', 'redirect_host', 1),
            @('wrong_source', 302, $cdn, 'url', 1),
            @('wrong_final', 302, $cdn, 'url', 2),
            @('final_status', 302, $cdn, 'http_status (503)', 2),
            @('final_size', 302, $cdn, 'size', 2),
            @('final_digest', 302, $cdn, 'digest', 2)
        )
        $redirectFamilies = @(
            @{ Label = 'archive'; Source = $speechUrl; Path = $archivePath; Name = $archiveName
                Save = { Save-HexQualificationPublicArchive $fixtureStage } },
            @{ Label = 'model'; Source = $fixtureModel.url; Path = $modelPath; Name = $fixtureModel.filename
                Save = { Save-HexQualificationModel $fixtureStage } }
        )
        $completedModelRedirects = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($family in $redirectFamilies) {
            $familyCases = $redirectCases
            if ($family.Label -ceq 'model') {
                $familyCases += ,@('final_partial', 302, $cdn, 'http_status (206)', 2)
            }
            foreach ($case in $familyCases) {
                $name, $status, $location, $reason, $requests = $case
                $redirectTrace.Name = $name
                $redirectTrace.Status = $status
                $redirectTrace.Location = $location
                $redirectTrace.Source = $family.Source
                $redirectTrace.Sent.Clear()
                $fixtureName = "$($family.Label)_redirect_$name"
                if ($reason) {
                    $message = '\A' + [regex]::Escape("Hex $($family.Label) acquisition failed: $reason.") + '\z'
                    Assert-QualificationFilesRefused $fixtureName $message $family.Save
                } else {
                    if ($family.Label -ceq 'model') {
                        if (@(& $family.Save *>&1).Count) { throw 'Model acquisition emitted output on success.' }
                    } else {
                        $saved = & $family.Save
                        if ($saved -cne $family.Path) { throw 'Unexpected redirect adapter output.' }
                    }
                    Assert-HexQualificationFile $fixtureStage $family.Name $fixtureArtifact
                    [IO.File]::Delete($family.Path)
                    "ok qualification.files.$fixtureName"
                }
                if ($redirectTrace.Sent.Count -ne $requests -or !$adapterTrace.CookiesDisabled -or [IO.File]::Exists($family.Path)) {
                    throw "Redirect fixture $fixtureName did not preserve its request or retention boundary."
                }
                if ($family.Label -ceq 'model') { $null = $completedModelRedirects.Add($name) }
            }
        }
        $requiredModelRedirects = 'one_hop_301', 'one_hop_302', 'one_hop_307', 'one_hop_308', 'second_redirect',
            'http', 'suffix_attack', 'prefix_attack', 'userinfo', 'empty_userinfo', 'missing_location', 'relative', 'port', 'fragment'
        foreach ($requiredCase in $requiredModelRedirects) {
            if (!$completedModelRedirects.Contains($requiredCase)) { throw "Model redirect fixture did not complete $requiredCase." }
        }
        'ok model.one_hop'
        'ok model.redirect_hosts_refused'
        'ok model.second_hop_refused'
        $redirectTrace.Name = 'installer'
        $redirectTrace.Status = 302
        $redirectTrace.Location = $cdn
        $redirectTrace.Source = $installerUrl
        $redirectTrace.Sent.Clear()
        $installerRefusal = '\Awindows_x86_64\.installer requires HTTP 200 from its exact URL without redirects\.\z'
        Assert-QualificationFilesRefused installer_redirect_refused $installerRefusal {
            Save-HexQualificationInstaller $fixtureStage
        }
        if ($redirectTrace.Sent.Count -ne 1 -or $adapterTrace.CookiesDisabled -or [IO.File]::Exists($installerPath) -or
            $adapterTrace.Signatures -ne 2) { throw 'Installer redirect changed its original acquisition boundary.' }
        'ok qualification.files.archive_redirects'
        $optedInstaller = Get-HexArtifacts $fixtureCandidate.manifest | Where-Object {
            $_.target -ceq 'windows_x86_64' -and $_.kind -ceq 'installer'
        }
        $redirectTrace.Sent.Clear()
        Assert-QualificationFilesRefused installer_redirect_opt_in_refused $installerRefusal {
            Save-HexQualificationDownload $fixtureStage $optedInstaller -AllowPinnedCdnRedirect -Verify { $adapterTrace.Signatures++ }
        }
        if ($redirectTrace.Sent.Count -ne 1 -or [IO.File]::Exists($installerPath) -or $adapterTrace.Signatures -ne 2) {
            throw 'Redirect opt-in changed the installer refusal.'
        }
        'ok model.installer_redirect_still_refused'

        $redirectTrace.Source = $fixtureModel.url
        $modelFilename = $fixtureModel.filename
        try {
            foreach ($invalidName in '_leading.gguf', '.leading.gguf', 'nested/model.gguf', 'nested\model.gguf') {
                $fixtureModel.filename = $invalidName
                $redirectTrace.Sent.Clear()
                $null = Assert-QualificationFilesRefused model_invalid_filename '\AHex model acquisition failed: pin_or_staging\.\z' {
                    Save-HexQualificationModel $fixtureStage
                }
                if ($redirectTrace.Sent.Count) { throw 'Invalid model filename reached the transport.' }
            }
        } finally { $fixtureModel.filename = $modelFilename }
        'ok qualification.files.model_filename_guard'
        $nearModel = $fixtureModel | ConvertTo-Json -Depth 4 | ConvertFrom-Json -AsHashtable
        $nearModel.id = $fixtureModel.id.ToUpperInvariant()
        foreach ($variant in @(
            @{ Pin = $fixtureModel; OptIn = $false },
            @{ Pin = $nearModel; OptIn = $true }
        )) {
            $redirectTrace.Sent.Clear()
            Assert-QualificationFilesRefused model_redirect_admission '\Ahex_model\.gguf requires HTTP 200 from its exact URL without redirects\.\z' {
                Save-HexQualificationDownload $fixtureStage $variant.Pin -AllowPinnedCdnRedirect:$variant.OptIn
            }
            if ($redirectTrace.Sent.Count -ne 1 -or [IO.File]::Exists($modelPath)) {
                throw 'A model redirect outside the explicit pin and opt-in reached acquisition.'
            }
        }

        $redirectTrace.Sent.Clear()
        $runnerEnvironment = $env:RUNNER_ENVIRONMENT
        try {
            $env:RUNNER_ENVIRONMENT = 'self-hosted'
            Assert-QualificationFilesRefused model_hosted_only '\AHex model acquisition failed: pin_or_staging\.\z' {
                Save-HexQualificationModel $fixtureStage
            }
        } finally { $env:RUNNER_ENVIRONMENT = $runnerEnvironment }
        Assert-QualificationFilesRefused model_requires_owned_stage '\AHex model acquisition failed: pin_or_staging\.\z' {
            Save-HexQualificationModel $env:RUNNER_TEMP
        }
        if ($redirectTrace.Sent.Count -or [IO.File]::Exists($modelPath)) { throw 'Model staging refused after sending the request.' }

        $redirectTrace.Name = 'transport_canary'
        Assert-QualificationFilesRefused model_transport_canaries '\AHex model acquisition failed: transport\.\z' {
            Save-HexQualificationModel $fixtureStage *>&1
        }
        if ($redirectTrace.Sent.Count -ne 2 -or [IO.File]::Exists($modelPath)) { throw 'Model transport fault missed the second request.' }
        'ok model.public_error_canaries'

        $redirectTrace.Name = 'retention'
        foreach ($fault in 'reread', 'dispose') {
            $redirectTrace.Sent.Clear()
            $adapterTrace.RereadReached = $false
            $adapterClient.RetainedBeforeDisposal = $false
            if ($fault -ceq 'reread') { $adapterTrace.Diagnostic = 'retention' }
            else { $adapterClient.DisposeFault = $modelPath }
            try {
                Assert-QualificationFilesRefused "model_retention_$fault" '\AHex model acquisition failed: retention\.\z' {
                    Save-HexQualificationModel $fixtureStage *>&1
                }
            } finally {
                $adapterTrace.Diagnostic = ''
                $adapterClient.DisposeFault = ''
            }
            $reached = if ($fault -ceq 'reread') { $adapterTrace.RereadReached } else { $adapterClient.RetainedBeforeDisposal }
            if (!$reached -or $redirectTrace.Sent.Count -ne 2 -or [IO.File]::Exists($modelPath)) {
                throw "Model retention fixture $fault did not exercise deletion after staging."
            }
        }
        'ok model.failed_retention_deleted'

        $redirectTrace.Sent.Clear()
        [IO.File]::WriteAllText($modelPath, 'already staged')
        Assert-QualificationFilesRefused model_stage_collision '\AHex model acquisition failed: pin_or_staging\.\z' {
            Save-HexQualificationModel $fixtureStage
        }
        if ($redirectTrace.Sent.Count -ne 2 -or [IO.File]::ReadAllText($modelPath) -cne 'already staged') {
            throw 'Model acquisition did not preserve the pre-existing staged file.'
        }
        [IO.File]::Delete($modelPath)
    } finally {
        foreach ($functionPath in $originalFunctions.Keys) {
            Set-Item -LiteralPath $functionPath -Value $originalFunctions[$functionPath]
        }
    }

    $filePins = Get-HexQualificationPins
    foreach ($name in @($filePins.hex_files.Keys)) {
        $filePins.hex_files[$name] = Write-QualificationFixture $name $name
    }
    $audio = Write-QualificationFixture 'public-audio.wav' 'synthetic speech fixture'
    $filePins.public_speech.bytes = $audio.bytes
    $filePins.public_speech.sha256 = $audio.sha256
    $localPinsJson = $filePins | ConvertTo-Json -Depth 8
    function Get-HexQualificationPins { $localPinsJson | ConvertFrom-Json -AsHashtable }
    $stagedPrepare = $prepare | ConvertFrom-Json -AsHashtable
    $stagedPrepare.hex_files = $filePins.hex_files
    $stagedPrepare.public_speech = $filePins.public_speech
    $prepareJson = $stagedPrepare | ConvertTo-Json -Depth 8
    $null = Assert-HexQualificationInputs $prepareJson 'prepare' $source $fixtureStage
    'ok qualification.files.inputs_prepare_pass'

    $audioPath = Join-Path $fixtureStage 'public-audio.wav'
    $audioBytes = [IO.File]::ReadAllBytes($audioPath)
    [IO.File]::WriteAllText($audioPath, 'short')
    try {
        Assert-QualificationFilesRefused short_public_audio 'size mismatch: public-audio.wav' {
            Assert-HexQualificationInputs $prepareJson 'prepare' $source $fixtureStage
        }
    } finally { [IO.File]::WriteAllBytes($audioPath, $audioBytes) }

    $externalAudioPath = Join-Path $fixtureRoot 'external-audio.wav'
    [IO.File]::Move($audioPath, $externalAudioPath)
    try {
        $null = New-Item -ItemType SymbolicLink -Path $audioPath -Target $externalAudioPath
        Assert-QualificationFilesRefused linked_audio_leaf 'Reparse point in qualification path' {
            Assert-HexQualificationInputs $prepareJson 'prepare' $source $fixtureStage
        }
    } finally {
        [IO.File]::Delete($audioPath)
        [IO.File]::Move($externalAudioPath, $audioPath)
    }

    $stagedFull = $prepareJson | ConvertFrom-Json -AsHashtable
    $stagedFull.mode = 'full'
    $null = $stagedFull.Remove('hex_model')
    $stagedFull.sidenote = @{ source_commit = $source; toolchain = '1.95.0-x86_64-pc-windows-gnu'; features = @('dev', 'asr-runtime')
        artifact_id = 1 }
    $stagedFull.probe = @{ source_commit = 'c' * 40; toolchain = '10.0.100'; features = @(); artifact_id = 2 }
    $stagedFull.required_capabilities = @{ public_input = $true; listener = $true; reconciliation = 'pre_adoption_safe_rejection'
        network_control = $true; update_suppression_witness = $true }
    foreach ($producer in @(@('sidenote', 'sidenote.exe'), @('probe', 'public-probe.exe'))) {
        $name, $fileName = $producer
        $identity = Write-QualificationFixture $fileName $name
        $stagedFull[$name].bytes = $identity.bytes
        $stagedFull[$name].sha256 = $identity.sha256
    }
    $frozenFiles = @{ sidenote = $stagedFull.sidenote; probe = $stagedFull.probe } | ConvertTo-Json -Depth 8
    $stagedJson = $stagedFull | ConvertTo-Json -Depth 8
    $null = Assert-HexQualificationInputs $stagedJson 'full' $source $fixtureStage $frozenFiles
    'ok qualification.files.inputs_full_pass'
    Assert-HexQualificationInstalledImages $fixtureStage
    'ok qualification.files.installed_images_pass'

    foreach ($directoryCase in 'relative', 'empty') {
        $invalidDirectory = if ($directoryCase -eq 'relative') { 'stage' } else { '' }
        Assert-QualificationFilesRefused "inputs_${directoryCase}_directory" 'Qualification directory must be fully qualified' {
            Assert-HexQualificationInputs $prepareJson 'prepare' $source $invalidDirectory
        }
        Assert-QualificationFilesRefused "images_${directoryCase}_directory" 'Qualification directory must be fully qualified' {
            Assert-HexQualificationInstalledImages $invalidDirectory
        }
    }

    $junctionPath = Join-Path $fixtureRoot 'ancestor-junction'
    $null = New-Item -ItemType Junction -Path $junctionPath -Target $fixtureParent
    try {
        Assert-QualificationFilesRefused junction_in_image_ancestors 'Reparse point in qualification path' {
            Assert-HexQualificationInstalledImages (Join-Path $junctionPath 'stage')
        }
    } finally { [IO.Directory]::Delete($junctionPath) }

    $exe = Join-Path $fixtureStage 'hex.exe'
    $console = Join-Path $fixtureStage 'hex.com'
    $exeBytes = [IO.File]::ReadAllBytes($exe)
    $consoleBytes = [IO.File]::ReadAllBytes($console)
    try {
        [IO.File]::WriteAllBytes($console, $exeBytes)
        Assert-QualificationFilesRefused installed_console_digest 'SHA-256 mismatch: hex.com' {
            Assert-HexQualificationInstalledImages $fixtureStage
        }
        [IO.File]::Delete($console)
        Assert-QualificationFilesRefused installed_console_missing 'Missing qualification file: hex.com' {
            Assert-HexQualificationInstalledImages $fixtureStage
        }
        [IO.File]::WriteAllBytes($console, $exeBytes)
        [IO.File]::WriteAllBytes($exe, $consoleBytes)
        Assert-QualificationFilesRefused installed_images_swapped 'SHA-256 mismatch: hex.exe' {
            Assert-HexQualificationInstalledImages $fixtureStage
        }
    } finally {
        [IO.File]::WriteAllBytes($exe, $exeBytes)
        [IO.File]::WriteAllBytes($console, $consoleBytes)
    }

    [IO.File]::Delete((Join-Path $fixtureStage 'public-probe.exe'))
    Assert-QualificationFilesRefused producer_file_missing 'Missing qualification file: public-probe.exe' {
        Assert-HexQualificationInputs $stagedJson 'full' $source $fixtureStage $frozenFiles
    }
    $null = Write-QualificationFixture 'public-probe.exe' 'probe'
    $replacement = Write-QualificationFixture 'sidenote.exe' 'replaced'
    Assert-QualificationFilesRefused producer_file_mismatch 'SHA-256 mismatch: sidenote.exe' {
        Assert-HexQualificationInputs $stagedJson 'full' $source $fixtureStage $frozenFiles
    }
    $stagedFull.sidenote.sha256 = $replacement.sha256
    Assert-QualificationFilesRefused producer_replacement_with_matching_file 'qualification.sidenote.sha256' {
        Assert-HexQualificationInputs ($stagedFull | ConvertTo-Json -Depth 8) 'full' $source $fixtureStage $frozenFiles
    }
} finally {
    foreach ($file in [IO.Directory]::GetFiles($fixtureStage)) { [IO.File]::Delete($file) }
    [IO.Directory]::Delete($fixtureStage)
    [IO.Directory]::Delete($fixtureParent)
    [IO.Directory]::Delete($fixtureRoot)
}

'ok qualification.files'
