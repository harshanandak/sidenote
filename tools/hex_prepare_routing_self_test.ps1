#Requires -Version 7.4
$ErrorActionPreference = 'Stop'
$workflow = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../.github/workflows/release.yml')).Replace("`r`n", "`n")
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

# These fixtures read the workflow's job guards directly. They do not start Actions or checkout a second ref.
Assert-Route ($header -cmatch '(?m)^      hex_qualification:\n(?:^        [^\n]+\n)*^        type: choice\n' +
    '        options: \[none, prepare, full\]\n        default: none\n') 'mode_choices'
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
    $denial -cnotmatch '(?m)^      - uses:') 'unsupported_dispatch_fails'
$prepare = $jobs['hex-qualification-prepare']
$refCheck = $prepare.IndexOf('$env:GITHUB_REF -cne ''refs/heads/main'' -or $env:GITHUB_REF_PROTECTED -cne ''true''')
$checkout = $prepare.IndexOf('uses: actions/checkout@')
Assert-Route ($refCheck -ge 0 -and $checkout -gt $refCheck -and
    $prepare -cmatch '(?m)^          ref: \$\{\{ github\.sha \}\}\n          persist-credentials: false$') 'exact_ref_and_dispatch_sha'
Assert-Route ($prepare -cmatch '(?m)^    runs-on: windows-latest$' -and
    $prepare -cmatch '(?m)^    permissions:\n      contents: read$' -and
    $prepare -cmatch '(?m)^      - uses: actions/setup-python@[0-9a-f]{40} [^\n]*\n        id: python\n        with:\n' +
        '          python-version: ''3\.11''\n          architecture: x64$' -and
    $prepare -cmatch '(?m)^          HEX_PREPARE_PYTHON: \$\{\{ steps\.python\.outputs\.python-path \}\}$' -and
    $prepare -cmatch '(?m)^        run: pwsh -NoProfile -NonInteractive -File tools/qualify_hex_prepare\.ps1 -PythonExe "\$env:HEX_PREPARE_PYTHON"$'
) 'trusted_entry'
Assert-Route ([regex]::Matches($prepare, '(?m)^      - ').Count -eq 4) 'prepare_evidence_only'
'ok qualification.selection.protected_main'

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
