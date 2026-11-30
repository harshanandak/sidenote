$ErrorActionPreference = 'Stop'
$workflow = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../.github/workflows/ci.yml'))
if ($workflow -notmatch '(?ms)^  gate:.*?^    needs: \[[^\n]*\btools-windows\b' -or
    $workflow -notmatch 'TOOLS_WINDOWS: \$\{\{ needs\.tools-windows\.result \}\}/\$\{\{ needs\.changes\.outputs\.tools \}\}' -or
    $workflow -notmatch 'for job in [A-Z_ ]+\bTOOLS_WINDOWS\b.*; do') { throw 'FAIL runner.ci_gate' }
'ok runner.ci_gate'
foreach ($test in 'hex_proof_runner_self_test.ps1') {
    $path = Join-Path $PSScriptRoot $test
    if (![IO.File]::Exists($path)) { throw 'Missing Hex proof self-test.' }
    & (Join-Path $PSHOME 'pwsh.exe') -NoProfile -File $path
    if ($LASTEXITCODE -ne 0) { exit 1 }
}
