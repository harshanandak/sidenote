#Requires -Version 7.4
$ErrorActionPreference = 'Stop'
$workflowRoot = Join-Path $PSScriptRoot '../.github/workflows'
$workflow = [IO.File]::ReadAllText((Join-Path $workflowRoot 'release.yml')).Replace("`r`n", "`n")
$header, $jobText = $workflow -csplit '(?m)^jobs:\n', 2
$jobs = @{}
foreach ($job in [regex]::Matches($jobText, '(?ms)^  (?<id>[a-z][a-z0-9-]*):\n(?<body>.*?)(?=^  \S|\z)')) {
    $jobs.Add($job.Groups['id'].Value, $job.Groups['body'].Value)
}

function Assert-Route([bool]$Condition, [string]$Name) {
    if (!$Condition) { throw "FAIL qualification.selection.$Name" }
}

function Normalize-Route([string]$Expression) {
    ($Expression.Trim() -creplace '^\$\{\{\s*|\s*\}\}$', '') -creplace '\s+', ' '
}

function Assert-JobGuard([string]$Job, [string]$Expected) {
    $guard = [regex]::Match($jobs[$Job], '(?m)^    if: (?:(?:>-\n)(?<value>(?:^      [^\n]*\n)+)|(?<value>[^\n]*))')
    Assert-Route ($guard.Success -and (Normalize-Route $guard.Groups['value'].Value) -ceq (Normalize-Route $Expected)) $Job
}

# Read the job guards without dispatching Actions or checking out a second ref.
$modeInput = '(?m)^      hex_qualification:\n(?:^        [^\n]+\n)*^        type: choice\n' +
    '        options: \[none, prepare, full\]\n        default: none\n'
Assert-Route ($header -cmatch $modeInput) 'mode_choices'
Assert-Route ($header -cmatch '(?m)^      tag:\n(?:^        [^\n]+\n)*^        required: false\n') 'prepare_without_release_tag'
Assert-JobGuard 'hex-qualification-prepare' @'
github.event_name == 'workflow_dispatch' && inputs.hex_qualification == 'prepare' &&
!inputs.prove_published && github.ref == 'refs/heads/main' && github.ref_protected
'@
Assert-JobGuard 'reject-hex-qualification' @'
github.event_name == 'workflow_dispatch' && inputs.hex_qualification != 'none' &&
(inputs.hex_qualification != 'prepare' || inputs.prove_published ||
github.ref != 'refs/heads/main' || !github.ref_protected)
'@
$denial = $jobs['reject-hex-qualification']
Assert-Route ($denial -cmatch '(?m)^    permissions: \{\}$' -and $denial -cmatch '(?m)^          exit 1$' -and
    $denial.Contains("echo 'Hex preparation requires a protected main dispatch with prepare selected and published proof disabled.' >&2") -and
    $denial -cnotmatch '(?m)^      - uses:') 'unsupported_dispatch_fails'
$prepare = $jobs['hex-qualification-prepare']
$preflight = [regex]::Match($prepare, '(?m)^      - name: Require the exact protected main ref\n' +
    '        shell: pwsh\n        run: \|\n(?<script>(?:^          [^\n]*\n)+)')
$checkout = $prepare.IndexOf('uses: actions/checkout@')
Assert-Route ($preflight.Success -and $checkout -gt ($preflight.Index + $preflight.Length) -and
    $prepare -cmatch '(?m)^          ref: \$\{\{ github\.sha \}\}\n          persist-credentials: false$') 'exact_ref_and_dispatch_sha'
$pythonStep = '(?m)^      - uses: actions/setup-python@[0-9a-f]{40} [^\n]*\n        id: python\n        with:\n' +
    '          python-version: ''3\.11''\n          architecture: x64$'
Assert-Route ($prepare -cmatch '(?m)^    runs-on: windows-latest$' -and
    $prepare -cmatch '(?m)^    permissions:\n      contents: read\n    steps:$' -and $prepare -cmatch $pythonStep -and
    $prepare -cmatch '(?m)^          HEX_PREPARE_PYTHON: \$\{\{ steps\.python\.outputs\.python-path \}\}$' -and
    $prepare -cmatch '(?m)^        run: pwsh -NoProfile -NonInteractive -File tools/qualify_hex_prepare\.ps1 -PythonExe "\$env:HEX_PREPARE_PYTHON"$'
) 'trusted_entry'
Assert-Route ([regex]::Matches($prepare, '(?m)^      - ').Count -eq 4) 'prepare_evidence_only'
$routes = @(Get-ChildItem -LiteralPath $workflowRoot -File | Where-Object Extension -in '.yml', '.yaml' |
    Select-String -Pattern 'qualify_hex_prepare\.ps1')
Assert-Route ($routes.Count -eq 1 -and $routes[0].Filename -ceq 'release.yml') 'only_workflow_route'
'ok qualification.selection.protected_main'

. (Join-Path $PSScriptRoot 'hex_proof_runner.ps1')
$source = $preflight.Groups['script'].Value -creplace '(?m)^ {10}', ''
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($source))
$cases = [ordered]@{
    protected_main = @{}
    pull_request = @{ GITHUB_EVENT_NAME = 'pull_request' }
    release = @{ GITHUB_EVENT_NAME = 'release' }
    push = @{ GITHUB_EVENT_NAME = 'push' }
    other_branch = @{ GITHUB_REF = 'refs/heads/topic' }
    tag = @{ GITHUB_REF = 'refs/tags/main' }
    wrong_case = @{ GITHUB_REF = 'refs/heads/Main' }
    unprotected = @{ GITHUB_REF_PROTECTED = 'false' }
    self_hosted = @{ RUNNER_ENVIRONMENT = 'self-hosted' }
    absent_actions = @{ GITHUB_ACTIONS = '' }
}
foreach ($name in $cases.Keys) {
    $environment = @{
        SystemRoot = $env:SystemRoot; USERPROFILE = $env:RUNNER_TEMP
        GITHUB_ACTIONS = 'true'; RUNNER_ENVIRONMENT = 'github-hosted'
        GITHUB_EVENT_NAME = 'workflow_dispatch'; GITHUB_REF = 'refs/heads/main'; GITHUB_REF_PROTECTED = 'true'
    }
    foreach ($key in $cases[$name].Keys) { $environment[$key] = $cases[$name][$key] }
    $runner = [HexProofRunner]::new(10000)
    try {
        $arguments = '-NoProfile', '-NonInteractive', '-EncodedCommand', $encoded
        $reply = $runner.Capture((Join-Path $PSHOME 'pwsh.exe'), $arguments, $env:RUNNER_TEMP, $environment,
            $runner.Overall, [Threading.CancellationToken]::None, 4KB, 4KB, $true)
    } finally { $runner.Dispose() }
    if ($name -ceq 'protected_main') {
        Assert-Route ($reply.Exit -eq 0 -and !$reply.Output -and !$reply.Error) 'preflight_protected_main'
    } else {
        Assert-Route ($reply.Exit -eq 1 -and !$reply.Output -and
            $reply.Error -cmatch '\AHex preparation requires a protected main dispatch\.\r?\n\z') "preflight_$name"
        "ok qualification.selection.refusal.$name"
    }
}
'ok qualification.selection.refusal'

Assert-JobGuard 'select-green-ci' @'
github.event_name == 'pull_request' &&
!((github.event.action == 'labeled' || github.event.action == 'unlabeled') && github.event.label.name != 'release-proof')
'@
Assert-JobGuard 'package' @'
(github.event_name != 'workflow_dispatch' || inputs.hex_qualification == 'none') &&
(github.event_name != 'push' || !github.event.deleted) && !inputs.prove_published &&
(github.event_name != 'pull_request' ||
!((github.event.action == 'labeled' || github.event.action == 'unlabeled') && github.event.label.name != 'release-proof')) &&
(github.event_name != 'workflow_run' ||
(github.event.workflow_run.conclusion == 'success' && github.event.workflow_run.event == 'push' &&
github.event.workflow_run.head_branch == 'main' && github.event.workflow_run.head_repository.full_name == github.repository &&
github.event.workflow_run.head_sha == github.sha))
'@
Assert-JobGuard 'update-proof' @'
github.event_name == 'pull_request' && contains(github.event.pull_request.labels.*.name, 'release-proof') &&
!((github.event.action == 'labeled' || github.event.action == 'unlabeled') && github.event.label.name != 'release-proof')
'@
Assert-JobGuard 'exact-package-proof' @'
!cancelled() &&
(github.event_name != 'workflow_dispatch' || inputs.hex_qualification == 'none') &&
(inputs.prove_published ||
(github.event_name != 'workflow_dispatch' && needs.package.result == 'success' &&
(github.event_name != 'pull_request' || contains(github.event.pull_request.labels.*.name, 'release-proof'))))
'@
Assert-JobGuard 'publish-dry-run' @'
github.event_name == 'pull_request' ||
(github.event_name == 'workflow_dispatch' && inputs.hex_qualification == 'none')
'@
Assert-JobGuard 'publish' @'
!cancelled() &&
(github.event_name == 'push' || github.event_name == 'workflow_run') &&
needs.exact-package-proof.result == 'success' &&
needs.exact-package-proof.outputs.artifact-id != '' &&
needs.exact-package-proof.outputs.artifact-id == needs.package.outputs.artifact-id
'@
'ok qualification.selection.release_exclusion'
