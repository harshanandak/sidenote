function Get-QualificationFixtureIdentity([byte[]]$Bytes) {
    $sha = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes)).ToLowerInvariant()
    @{ bytes = $Bytes.Length; sha256 = $sha }
}

function New-QualificationFixtureReply($Request, [byte[]]$Bytes) {
    $reply = [Net.Http.HttpResponseMessage]::new([Net.HttpStatusCode]::OK)
    $reply.RequestMessage = $Request
    $reply.Content = [Net.Http.ByteArrayContent]::new($Bytes)
    $reply
}

function New-HexProofFixtureBinary([string]$Image) {
    $source = Join-Path $PSScriptRoot 'hex_proof_fake.cs'
    $compile = "Add-Type -Path '$($source.Replace("'", "''"))' -OutputAssembly '$($Image.Replace("'", "''"))'" +
        ' -OutputType ConsoleApplication -ReferencedAssemblies System.dll,System.Web.Extensions.dll -ErrorAction Stop'
    & powershell.exe -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($compile)))
    if ($LASTEXITCODE) { throw 'Hex fixture compilation failed.' }
}
