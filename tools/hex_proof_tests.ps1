$ErrorActionPreference = 'Stop'
$workflow = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../.github/workflows/ci.yml'))
if ($workflow -notmatch '(?ms)^  gate:.*?^    needs: \[[^\n]*\btools-windows\b' -or
    $workflow -notmatch 'TOOLS_WINDOWS: \$\{\{ needs\.tools-windows\.result \}\}/\$\{\{ needs\.changes\.outputs\.tools \}\}' -or
    $workflow -notmatch 'for job in [A-Z_ ]+\bTOOLS_WINDOWS\b.*; do') { throw 'FAIL runner.ci_gate' }
'ok runner.ci_gate'
function Invoke-ProofSelfTest([string]$path) {
    if (![IO.File]::Exists($path)) { throw 'Missing Hex proof self-test.' }
    $PSNativeCommandUseErrorActionPreference = $false
    & (Join-Path $PSHOME 'pwsh.exe') -NoProfile -File $path 2>&1 | ForEach-Object {
        if ([string]$_ -cmatch 'hex-proof-(output|path)-canary') { throw 'FAIL runner.fixed_step_messages (a canary escaped)' }
        $_
    }
    if ($LASTEXITCODE -ne 0) { throw 'Hex proof self-test failed.' }
}

$registration = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid()))).FullName
$failing = Join-Path $registration 'failing.ps1'
try {
    [IO.File]::WriteAllText($failing, 'exit 7')
    foreach ($case in @(
        @{ Path = (Join-Path $registration 'missing.ps1'); Expected = 'Missing Hex proof self-test.' }
        @{ Path = $failing; Expected = 'Hex proof self-test failed.' }
    )) {
        try { Invoke-ProofSelfTest $case.Path } catch {
            if ($_.Exception.Message -ceq $case.Expected) { continue }
            throw "FAIL runner.test_registration (unexpected message length=$($_.Exception.Message.Length))"
        }
        throw "FAIL runner.test_registration (expected $($case.Expected))"
    }
} finally {
    [IO.File]::Delete($failing)
    [IO.Directory]::Delete($registration)
}

'hex_proof_runner_self_test.ps1', 'hex_proof_capture_self_test.ps1', 'hex_proof_workspace_self_test.ps1',
'hex_proof_json_self_test.ps1', 'qualify_hex_pair_self_test.ps1', 'hex_qualification_contract_self_test.ps1' | ForEach-Object {
    Invoke-ProofSelfTest (Join-Path $PSScriptRoot $_)
} | Tee-Object -Variable results
if ($results -cnotcontains 'ok runner.resident_nul' -or $results -cnotcontains 'ok runner.fixed_step_messages' -or
    $results -cnotcontains 'ok workspace.breakaway_denied' -or $results -cnotcontains 'ok json.projection' -or
    $results -cnotcontains 'ok pair.fixed_messages' -or $results -cnotcontains 'ok qualification.contract') {
    throw 'FAIL runner.test_registration (expected fixture reports were absent)'
}
'ok runner.test_registration'
