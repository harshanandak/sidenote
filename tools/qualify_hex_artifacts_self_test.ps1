#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
$wrapper = Join-Path $PSScriptRoot 'qualify_hex_artifacts.ps1'
try { . $wrapper; throw 'The wrapper accepted dot-sourcing.' }
catch { if ($_.Exception.Message -cne 'Run the qualification tool with -File.') { throw } }
$ast = [Management.Automation.Language.Parser]::ParseFile(
    (Join-Path $PSScriptRoot 'qualify_hex_artifact_signature.ps1'), [ref]$null, [ref]$null)
$verifier = $ast.Find({ param($n) $n -is [Management.Automation.Language.CommandAst] -and $n.GetCommandName() -like '*Get-AuthenticodeSignature' }, $true)
if ($verifier.GetCommandName() -cne 'Microsoft.PowerShell.Security\Get-AuthenticodeSignature') { throw 'The verifier must be module-qualified.' }
. (Join-Path $PSScriptRoot 'qualify_hex_artifacts_internal.ps1')
$stage = if ($IsWindows) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }

function Assert-BlockedStage($Path) {
    try { $null = Get-HexStageRoot $Path; throw 'The staging directory was accepted.' }
    catch { if ($_.Exception.Message -cne 'Staging must be outside the checkout and protected user directories.') { throw } }
}
Assert-BlockedStage $PSScriptRoot
Assert-BlockedStage $HOME
if (!$IsWindows) {
    $link = Join-Path $stage ("hex-stage-test-" + [guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType SymbolicLink -Path $link -Target (Split-Path $PSScriptRoot)
    try { Assert-BlockedStage (Join-Path $link 'tools') }
    finally { [IO.Directory]::Delete($link) }
}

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
    $collisions = [Collections.Generic.List[string]]::new()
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
                    'wrong_uri' { $request.RequestUri = [uri]'https://example.invalid/redirect' }
                    'collision' { [IO.File]::WriteAllText($path, 'pre-existing'); $collisions.Add($path) }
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
            if ($file.CanWrite -or !$file.CanRead) { throw 'Verification requires a held read-only handle.' }
            $reader = [IO.File]::OpenRead($path)
            try { if ($reader.Length -ne $contents[$id].Length) { throw 'Signer could not see the complete file.' } }
            finally { $reader.Dispose() }
            try { [IO.File]::Open($path, 'Open', 'Write', 'None').Dispose(); throw 'The staged file was not held.' }
            catch [IO.IOException] {}
            @{
                status = 'Valid'; timestamped = $true
                signer = if ($id -ceq $Target -and $Fault -eq 'signer') { 'Unexpected signer' } else { $manifest.signer }
            }
        } $stage | ForEach-Object { $evidence.Add($_) }
    } catch { $errorText = $_.Exception.Message }
    if ($calls.Count -ne $ExpectedRequests) { throw "Expected $ExpectedRequests fake GETs, got $($calls.Count): $errorText" }
    if ($Fault -eq 'collision') {
        $existing = $collisions[0]
        if (!$errorText -or $evidence.Count -ne 0 -or [IO.File]::ReadAllText($existing) -cne 'pre-existing') {
            throw 'Cleanup must preserve the file that CreateNew refused.'
        }
        [IO.File]::Delete($existing)
        [IO.Directory]::Delete((Split-Path $existing))
        return
    }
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
    Invoke-Fixture -Fault truncated -Target $id -ExpectedError "$id body is truncated." -ExpectedRequests ($i + 1)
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
Invoke-Fixture -Fault wrong_uri -Target $first -ExpectedError "$first requires HTTP 200 from its exact URL without redirects." -ExpectedRequests 1
Invoke-Fixture -Fault collision -Target $first -ExpectedRequests 1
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
function Assert-DownloadRefused([string]$Name, [string]$Expected, [scriptblock]$Run) {
    $output = [Collections.Generic.List[object]]::new()
    try { & $Run | ForEach-Object { $output.Add($_) } }
    catch {
        if ($_.Exception.Message -cnotmatch $Expected -or $output.Count -ne 0) {
            throw "FAIL artifacts.$Name (wrong refusal or emitted a result): $_"
        }
        return "ok artifacts.$Name"
    }
    throw "FAIL artifacts.$Name (accepted)"
}

Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

public sealed class HexStageFaultFixture : FileStream
{
    private readonly string fault;
    private readonly CancellationToken deadline;
    private readonly CancellationTokenSource cancelDuringRead;
    public bool Reached { get; private set; }

    public HexStageFaultFixture(string path, string fault, CancellationToken deadline)
        : this(path, fault, deadline, null) {}

    public HexStageFaultFixture(string path, string fault, CancellationToken deadline, CancellationTokenSource cancelDuringRead)
        : base(path, FileMode.Open, FileAccess.Read, FileShare.Read, 65536, true)
    {
        this.fault = fault;
        this.deadline = deadline;
        this.cancelDuringRead = cancelDuringRead;
    }

    public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken token = default)
    {
        if (fault != "reread") return await base.ReadAsync(buffer, token);
        Reached = true;
        if (token != deadline) throw new InvalidOperationException("Staged reread did not receive its deadline.");
        if (cancelDuringRead != null) cancelDuringRead.Cancel();
        await Task.Delay(1500, token);
        throw new InvalidOperationException("Staged reread deadline did not fire.");
    }

    protected override void Dispose(bool disposing)
    {
        base.Dispose(disposing);
        if (!disposing || Reached || fault == "reread") return;
        Reached = true;
        if (fault == "close") throw new IOException("Synthetic stage close failure.");
        if (!deadline.WaitHandle.WaitOne(1500)) throw new IOException("Cleanup deadline did not fire.");
    }

    public static async Task CancelAfterReady(string path, CancellationTokenSource source)
    {
        for (int attempt = 0; attempt < 150 && !File.Exists(path); attempt++) await Task.Delay(10);
        source.Cancel();
    }
}

public sealed class HexModelBodyFixture : MemoryStream
{
    public int ReadCount { get; private set; }
    public int FirstReadLimit { get; private set; }
    public int FirstReadMaxBytes { get; set; }
    public int SecondReadLimit { get; private set; }
    public long SecondReadPosition { get; private set; }

    public HexModelBodyFixture(byte[] bytes) : base(bytes, false) {}

    public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken token)
    {
        if (ReadCount++ == 0) FirstReadLimit = count;
        else if (ReadCount == 2)
        {
            SecondReadLimit = count;
            SecondReadPosition = Position;
        }
        if (ReadCount == 1 && FirstReadMaxBytes > 0) count = Math.Min(count, FirstReadMaxBytes);
        return base.ReadAsync(buffer, offset, count, token);
    }
}
'@

$folder = [IO.Directory]::CreateDirectory((Join-Path (Get-HexStageRoot $stage) ([guid]::NewGuid()))).FullName
$path = Join-Path $folder 'pinned.bin'
$modelPath = Join-Path $folder 'model-fixture.gguf'
$readyPath = Join-Path $folder 'worker.ready'
$cancel = [Threading.CancellationTokenSource]::new()
$workerCancel = [Threading.CancellationTokenSource]::new()
$signal = $null
$sample = [Text.Encoding]::UTF8.GetBytes('sample')
$fixtureArtifact = @{
    target = 'fixture'; kind = 'bytes'; url = 'https://example.invalid/frozen'
    bytes = $sample.Length
    sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($sample)).ToLowerInvariant()
}
try {
    & {
        $publishedModel = @{}
        $publishedRecord = Get-HexQualificationModelPin
        foreach ($key in $publishedRecord.Keys) { $publishedModel[$key] = $publishedRecord[$key] }
        $sizeFailure = '\ARequire an integer download size from 1 byte through 512 MiB\.\z'
        $budgetFailure = '\AExtended download deadline requires the exact frozen Hex model pin\.\z'
        $sent = '\ASynthetic policy request was admitted\.\z'
        $stopAtSend = {
            param($request, $token)
            if ($request.Method.Method -cne 'GET' -or $request.RequestUri.AbsoluteUri -cne $policyPin.url -or !$token.CanBeCanceled) {
                throw 'Unexpected synthetic policy request.'
            }
            throw 'Synthetic policy request was admitted.'
        }
        function Assert-ModelPolicy($policyPin, [int]$budget, [string]$reason) {
            $null = Assert-DownloadRefused model_policy $reason {
                Read-HexPinnedDownload $policyPin $modelPath $stopAtSend -Keep -TimeoutMs $budget
            }
            if ([IO.File]::Exists($modelPath)) { throw 'Policy check staged a model file.' }
        }
        function Get-ModelNearMiss($Model, [string]$Field) {
            $changed = $Model.Clone()
            $changed[$Field] = switch -CaseSensitive ($Field) {
                'bytes' { $Model.bytes + 1 }
                'sha256' { 'f' * 64 }
                'url' { $Model.url + '?other=1' }
                default { $Model[$Field] + '-changed' }
            }
            $changed
        }
        function Assert-ModelLookalikes($Model, [int]$Budget, [string]$Reason) {
            $nulTarget = $Model.Clone()
            $nulTarget.target = "hex_$([char]0)model"
            Assert-ModelPolicy $nulTarget $Budget $Reason
            $caseId = $Model.Clone()
            $caseId.id = $Model.id.ToUpperInvariant()
            Assert-ModelPolicy $caseId $Budget $Reason
        }
        $ordinary = @($artifacts) + [pscustomobject]@{ target = 'public_speech'; kind = 'archive' }
        foreach ($item in $ordinary) {
            $other = $publishedModel.Clone()
            $other.target = $item.target
            $other.kind = $item.kind
            $other.bytes = 512MB
            Assert-ModelPolicy $other 120000 $sent
            Assert-ModelPolicy $other 120001 $budgetFailure
            $other.bytes++
            Assert-ModelPolicy $other 120000 $sizeFailure
        }
        foreach ($key in $publishedModel.Keys) {
            Assert-ModelPolicy (Get-ModelNearMiss $publishedModel $key) 120000 $sizeFailure
        }
        Assert-ModelLookalikes $publishedModel 120000 $sizeFailure
        $stringSize = $publishedModel.Clone()
        $stringSize.bytes = [string]$stringSize.bytes
        Assert-ModelPolicy $stringSize 120000 $sizeFailure
        Assert-ModelPolicy $publishedModel 120000 $sent
        'ok model.other_kind_cap'
        Assert-ModelPolicy $publishedModel 600000 $sent
        Assert-ModelPolicy $publishedModel 600001 '600000'

        # Override the frozen getter only inside this fixture scope. The policy still compares the entire tuple.
        $fixtureModelPin = $publishedModel.Clone()
        $fixtureModelPin.bytes = $sample.Length
        $fixtureModelPin.sha256 = $fixtureArtifact.sha256
        function Get-HexQualificationModelPin { $fixtureModelPin.Clone() }
        foreach ($key in $fixtureModelPin.Keys) {
            Assert-ModelPolicy (Get-ModelNearMiss $fixtureModelPin $key) 120001 $budgetFailure
        }
        Assert-ModelLookalikes $fixtureModelPin 120001 $budgetFailure
        'ok model.extended_timeout_scoped'

        $modelTrace = @{ body = $null; reread = $null; verified = $false; token = $null }
        $sendModelBytes = {
            param($request, $token)
            if ($request.RequestUri.AbsoluteUri -cne $fixtureModelPin.url -or !$token.CanBeCanceled) {
                throw 'Unexpected synthetic model request.'
            }
            $modelTrace.token = $token
            $modelTrace.body = [HexModelBodyFixture]::new($bodyBytes)
            if ($modelFault -ceq 'partial_stream_overrun') { $modelTrace.body.FirstReadMaxBytes = 3 }
            $modelReply = [Net.Http.HttpResponseMessage]::new([Net.HttpStatusCode]::OK)
            $modelReply.RequestMessage = $request
            $modelReply.Content = [Net.Http.StreamContent]::new($modelTrace.body)
            $modelReply.Content.Headers.ContentLength = $fixtureModelPin.bytes
            $modelReply
        }
        $verifyModelBytes = {
            $modelTrace.verified = $true
            'verified'
        }
        $priorStageOpen = ${function:Open-HexDownloadStage}
        $rereadCancel = [Threading.CancellationTokenSource]::new()
        $modelFault = ''
        function Open-HexDownloadStage($Path, $Write, $Token) {
            if (!$Write) {
                if ($modelFault -cin 'reread_timeout', 'reread_cancelled') {
                    $cancelRead = if ($modelFault -ceq 'reread_cancelled') { $rereadCancel }
                    $modelTrace.reread = [HexStageFaultFixture]::new($Path, 'reread', $Token, $cancelRead)
                    return $modelTrace.reread
                }
                if ($modelFault -ceq 'changed_stage') { [IO.File]::WriteAllBytes($Path, $wrongDigest) }
            }
            & $priorStageOpen $Path $Write $Token
        }
        try {
            $wrongDigest = [Text.Encoding]::UTF8.GetBytes('change')
            foreach ($case in @(
                @('stream_overrun', ($sample + [byte]0), '\Ahex_model\.gguf body is larger than expected\.\z'),
                @('partial_stream_overrun', ($sample + [byte]0), '\Ahex_model\.gguf body is larger than expected\.\z'),
                @('digest_refused', $wrongDigest, '\Ahex_model\.gguf SHA-256 mismatch\.\z'),
                @('changed_stage', $sample, '\Ahex_model\.gguf staged SHA-256 changed before verification\.\z')
            )) {
                $modelFault, $bodyBytes, $reason = $case
                $null = Assert-DownloadRefused $modelFault $reason {
                    Read-HexPinnedDownload $fixtureModelPin $modelPath $sendModelBytes $verifyModelBytes -Keep -TimeoutMs 600000
                }
                if ([IO.File]::Exists($modelPath) -or $modelTrace.verified) { throw 'Unverified model bytes were retained or verified.' }
                if ($modelFault -ceq 'stream_overrun') {
                    if ($modelTrace.body.ReadCount -ne 1 -or $modelTrace.body.FirstReadLimit -ne $fixtureModelPin.bytes + 1) {
                        throw 'Model overrun fixture did not exercise the pinned size plus one read.'
                    }
                    'ok model.stream_overrun'
                }
                if ($modelFault -ceq 'partial_stream_overrun') {
                    if ($modelTrace.body.ReadCount -ne 2 -or $modelTrace.body.FirstReadLimit -ne 7 -or
                        $modelTrace.body.SecondReadPosition -ne 3 -or $modelTrace.body.SecondReadLimit -ne 4) {
                        throw 'A six-byte model pin must request four bytes after reading the first three.'
                    }
                    'ok model.partial_stream_overrun'
                }
            }
            'ok model.digest_refused'
            $bodyBytes = $sample
            foreach ($modelFault in 'reread_timeout', 'reread_cancelled') {
                $callerCancels = $modelFault -ceq 'reread_cancelled'
                $rereadLimits = if ($callerCancels) { @{ TimeoutMs = 600000; CancellationToken = $rereadCancel.Token } }
                    else { @{ TimeoutMs = 750 } }
                $modelTrace.reread = $null
                $null = Assert-DownloadRefused $modelFault '\AModel reread cancellation observed\.\z' {
                    try { Read-HexPinnedDownload $fixtureModelPin $modelPath $sendModelBytes $verifyModelBytes -Keep @rereadLimits }
                    catch {
                        $cause = $_.Exception.GetBaseException()
                        if ($cause -isnot [OperationCanceledException] -or !$cause.CancellationToken.Equals($modelTrace.token)) { throw }
                        throw 'Model reread cancellation observed.'
                    }
                }
                if (!$modelTrace.reread.Reached -or !$modelTrace.token.IsCancellationRequested -or
                    $rereadCancel.IsCancellationRequested -ne $callerCancels -or
                    [IO.File]::Exists($modelPath) -or $modelTrace.verified) { throw 'Canceled staged model reached acceptance.' }
                "ok model.$modelFault"
            }

            $modelFault = ''
            $result = Read-HexPinnedDownload $fixtureModelPin $modelPath $sendModelBytes $verifyModelBytes -Keep -TimeoutMs 600000
            if ($result -cne 'verified' -or !$modelTrace.verified -or [IO.File]::ReadAllText($modelPath) -cne 'sample') {
                throw 'The verified synthetic model was not retained.'
            }
            $modelTrace.verified = $false
            [IO.File]::WriteAllText($modelPath, 'already staged')
            $null = Assert-DownloadRefused model_collision '\AModel staging collision observed\.\z' {
                try { Read-HexPinnedDownload $fixtureModelPin $modelPath $sendModelBytes $verifyModelBytes -Keep -TimeoutMs 600000 }
                catch {
                    if ($_.Exception.GetBaseException() -isnot [IO.IOException]) { throw }
                    throw 'Model staging collision observed.'
                }
            }
            if ($modelTrace.verified -or [IO.File]::ReadAllText($modelPath) -cne 'already staged') {
                throw 'Model staging collision did not preserve the existing file.'
            }
        } finally {
            $rereadCancel.Dispose()
        }
    }

    foreach ($case in @(
        @('download_size_string', 'integer download size', 'bytes', '1073741824'),
        @('download_size_fractional', 'integer download size', 'bytes', 6.5),
        @('download_size_zero', 'integer download size', 'bytes', 0),
        @('download_size_over_cap', 'integer download size', 'bytes', 513MB),
        @('download_noncanonical_url', 'canonical exact HTTPS', 'url', 'https://example.invalid/original/../other'),
        @('download_non_https', 'canonical exact HTTPS', 'url', 'http://example.invalid/frozen')
    )) {
        $name, $reason, $field, $value = $case
        $bad = $fixtureArtifact.Clone()
        $bad[$field] = $value
        Assert-DownloadRefused $name $reason {
            Read-HexPinnedDownload $bad $path { throw 'Unexpected send.' } -Keep
        }
    }

    $sendFixtureReply = {
        param($request, $token)
        if ($request.RequestUri.AbsoluteUri -cne $fixtureArtifact.url -or !$token.CanBeCanceled) { throw 'Invalid fake request.' }
        $reply = [Net.Http.HttpResponseMessage]::new([Net.HttpStatusCode]::OK)
        $reply.RequestMessage = $request
        $reply.Content = [Net.Http.ByteArrayContent]::new($sample)
        $reply
    }
    Assert-DownloadRefused download_elapsed_clock 'Hex download deadline expired' {
        Assert-HexDownloadDeadline ([Diagnostics.Stopwatch]::new()) 0 ([Threading.CancellationToken]::None)
    }

    $openStage = ${function:Open-HexDownloadStage}
    function Open-HexDownloadStage($Path, $Write, $Token) {
        if ($Write -or !$stageFault) { return & $openStage $Path $Write $Token }
        $seen.stream = [HexStageFaultFixture]::new($Path, $fault, $Token)
        $seen.stream
    }
    foreach ($case in @(
        @('download_late_verifier', 'external', 'Hex download deadline expired'),
        @('download_elapsed_verifier', 'elapsed', 'Hex download deadline expired'),
        @('download_stage_reread', 'reread', 'cancel'),
        @('download_stage_cleanup', 'cleanup', 'Hex download deadline expired'),
        @('download_stage_close', 'close', 'Synthetic stage close failure')
    )) {
        $name, $fault, $reason = $case
        $stageFault = $fault -in 'reread', 'cleanup', 'close'
        $limits = if ($fault -eq 'external') { @{ CancellationToken = $cancel.Token } } else { @{ TimeoutMs = 750 } }
        $seen = @{ verifier = $false; stream = $null }
        Assert-DownloadRefused $name $reason {
            Read-HexPinnedDownload $fixtureArtifact $path $sendFixtureReply {
                param($staged, $token)
                if (![IO.File]::Exists($staged) -or !$token.CanBeCanceled) { throw 'Verifier did not receive its guarded input.' }
                $seen.verifier = $true
                switch ($fault) {
                    'external' { $cancel.Cancel() }
                    'elapsed' { if (!$token.WaitHandle.WaitOne(1500)) { throw 'Verifier deadline did not fire.' } }
                    'reread' { throw 'Staged reread reached the verifier.' }
                }
                'verification must not escape'
            } -Keep @limits
        }
        if ([IO.File]::Exists($path) -or ($stageFault -and !$seen.stream.Reached) -or
            ($fault -ne 'reread' -and !$seen.verifier)) { throw "$name was not exercised and cleaned up." }
    }
    $stageFault = $false
    $pin = $fixtureArtifact.Clone()
    $result = Read-HexPinnedDownload $pin $path {
        param($request, $token)
        $pin.url = 'https://example.invalid/replacement'
        $pin.sha256 = '0' * 64
        & $sendFixtureReply $request $token
    } { 'verified' } -Keep
    if ($result -cne 'verified' -or [IO.File]::ReadAllText($path) -cne 'sample') {
        throw 'Verified download was not retained.'
    }
    'ok artifacts.download_keep_verified'
    $binary = if ($IsWindows) { 'pwsh.exe' } else { 'pwsh' }
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME $binary))
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($arg in '-NoProfile', '-NonInteractive', '-Command', "'synthetic signature output'") {
        $start.ArgumentList.Add($arg)
    }
    . (Join-Path $PSScriptRoot 'hex_proof_worker.ps1')
    $fixedWorkerFailure = '\AHex signature worker failed\.\z'
    if (!$IsWindows) {
        Assert-DownloadRefused signature_worker_requires_windows $fixedWorkerFailure {
            Invoke-HexVerificationWorker $start ([Threading.CancellationToken]::None)
        }
    }
    $workerDeadline = [Threading.CancellationTokenSource]::new(1500)
    try {
        $result = Invoke-HexVerificationWorker $start $workerDeadline.Token -PortableFixture
        if ($result.Trim() -cne 'synthetic signature output') { throw 'Unexpected signature worker output.' }
    } finally { $workerDeadline.Dispose() }
    foreach ($stream in 'Out', 'Error') {
        $cap = if ($stream -ceq 'Out') { 1MB } else { 64KB }
        $workerDeadline = [Threading.CancellationTokenSource]::new(5000)
        try {
            $start.ArgumentList[$start.ArgumentList.Count - 1] = "[Console]::$stream.Write(('x' * $cap))"
            $shown = Invoke-HexVerificationWorker $start $workerDeadline.Token -PortableFixture
            $expectedLength = if ($stream -ceq 'Out') { $cap } else { 0 }
            if ($shown.Length -ne $expectedLength) { throw 'Signature worker did not preserve the exact stream boundary.' }
        } finally { $workerDeadline.Dispose() }
        $workerDeadline = [Threading.CancellationTokenSource]::new(5000)
        try {
            $start.ArgumentList[$start.ArgumentList.Count - 1] = @"
[Console]::$stream.Write(('x' * $($cap + 1)))
[Console]::$stream.Flush()
[Threading.Thread]::Sleep([Threading.Timeout]::Infinite)
"@
            Assert-DownloadRefused "signature_worker_${stream}_cap" $fixedWorkerFailure {
                Invoke-HexVerificationWorker $start $workerDeadline.Token -PortableFixture
            }
        } finally { $workerDeadline.Dispose() }
    }
    $start.ArgumentList[$start.ArgumentList.Count - 1] = '[Console]::Write(''{"status":"Valid","signer":"Synthetic signer","timestamped":true}''); exit 7'
    $workerDeadline = [Threading.CancellationTokenSource]::new(5000)
    try {
        Assert-DownloadRefused signature_worker_nonzero $fixedWorkerFailure {
            Invoke-HexVerificationWorker $start $workerDeadline.Token -PortableFixture
        }
    } finally { $workerDeadline.Dispose() }
    $start.Environment['HEX_SIGNATURE_FIXTURE_READY'] = $readyPath
    $start.ArgumentList[$start.ArgumentList.Count - 1] = @'
[Console]::WriteLine('{"status":"Valid","signer":"Synthetic signer","timestamped":true}')
[Console]::Out.Flush()
$ready = $env:HEX_SIGNATURE_FIXTURE_READY
[IO.File]::WriteAllText("$ready.tmp", [string]$PID)
[IO.File]::Move("$ready.tmp", $ready)
[Threading.Thread]::Sleep([Threading.Timeout]::Infinite)
'@
    $signal = [HexStageFaultFixture]::CancelAfterReady($readyPath, $workerCancel)
    Assert-DownloadRefused download_signature_worker_deadline 'Worker cancellation observed' {
        try { Invoke-HexVerificationWorker $start $workerCancel.Token -PortableFixture }
        catch {
            $failure = $_.Exception
            while ($failure.InnerException) { $failure = $failure.InnerException }
            if ($failure -isnot [OperationCanceledException] -or !$failure.CancellationToken.Equals($workerCancel.Token)) { throw }
            throw 'Worker cancellation observed.'
        }
    }
    if (!(Test-Path -LiteralPath $readyPath)) { throw 'Signature worker never signaled readiness.' }
    $childId = [int][IO.File]::ReadAllText($readyPath)
    if (Get-Process -Id $childId -ErrorAction SilentlyContinue) { throw 'Canceled signature worker is still running.' }
} finally {
    if ($signal) { $null = $signal.GetAwaiter().GetResult() }
    $workerCancel.Dispose()
    $cancel.Dispose()
    foreach ($testFile in $path, $modelPath, $readyPath, "$readyPath.tmp") {
        [IO.File]::Delete($testFile)
    }
    [IO.Directory]::Delete($folder)
}
Write-Output 'Hex artifact qualification self-test passed.'
