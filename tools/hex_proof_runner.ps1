#Requires -Version 7.2
if (!$IsWindows) { throw 'Hex proof processes require Windows.' }
. (Join-Path $PSScriptRoot 'hex_proof_worker.ps1')
. (Join-Path $PSScriptRoot 'hex_proof_status_field.ps1')

function Start-ProofProcess($Runner, $Image, [string[]]$Argv, $Directory, $Environment,
    [long]$Until = $Runner.Overall) {
    $Runner.Start($Image, $Argv, $Directory, $Environment, $Until, $Runner.Job)
}

function Wait-ProofProcess($Runner, $Process, [long]$Until) {
    $remaining = $Runner.Remaining($Until)
    if (!$remaining -or ![HexProofRunner]::Wait($Process, $remaining) -or !$Runner.Remaining($Until)) {
        $Runner.Stop()
        throw 'Proof process timed out.'
    }
    [HexProofRunner]::ExitCode($Process)
}

function Throw-ProofFailure([string]$Step) {
    if ($Step -cnotmatch ('\A(?:input|admit|stage|evidence|install|verify-install|start|ready|' +
            'quit|stopped|relaunch|probe|final|cleanup\.(?:stop|processes|files|job))\z')) { $Step = 'input' }
    throw "Hex pair qualification failed: $Step."
}

function Invoke-ProofCommand($Runner, $Image, [string[]]$Argv, $Directory, $Environment, [int]$Limit,
    [string]$Step, [long]$Until = $Runner.Overall) {
    try {
        $Runner.Capture($Image, $Argv, $Directory, $Environment, [Math]::Min($Until, $Runner.Deadline($Limit)))
    } catch { Throw-ProofFailure $Step }
}

# The classifier validates the typed reply before returning a readiness state.
function Wait-ProofReady($Runner, $Image, $Directory, $Environment, [int]$Limit, [int]$CommandLimit,
    [scriptblock]$Classify, [scriptblock]$ValidateLaunch, [hashtable]$Diagnostic = @{}) {
    $until = $Runner.Deadline($Limit)
    $Diagnostic.predicate = 'expired'
    while ($Runner.Remaining($until)) {
        $Diagnostic.predicate = 'launch'
        if ($ValidateLaunch) { & $ValidateLaunch }
        try {
            $reply = Invoke-ProofCommand $Runner $Image @('status', '--json') $Directory $Environment $CommandLimit 'ready' $until
        } catch {
            $Diagnostic.predicate = if ($Runner.Remaining($until)) { 'status_command (unknown)' } else { 'expired' }
            throw
        }
        $Diagnostic.predicate = if ($reply.Exit -in 0, 3) { 'reply' } else { 'status_command' }
        $Diagnostic.exit = $reply.Exit
        $Diagnostic.code = 'unknown'
        try { $state = & $Classify $reply }
        catch { $Diagnostic.field = Get-ProofStatusField $_.Exception.Message; break }
        if ($state -isnot [string]) { break }
        if ($state -ceq 'ready' -and $reply.Exit -eq 0) {
            $Diagnostic.state = 'ready'
            if ($Runner.Remaining($until)) { return $reply }
        } elseif (!(($state -cin 'preparing', 'capture-unknown' -and $reply.Exit -eq 0) -or
            ($state -ceq 'not-running' -and $reply.Exit -eq 3) -or ($state -ceq 'not-ready' -and $reply.Exit -eq 1))) { break }
        else { $Diagnostic.state = $state }
        $Diagnostic.predicate = 'expired'
        if ($state -ceq 'ready') { break }
        Start-Sleep -Milliseconds ([Math]::Min(50, $Runner.Remaining($until)))
    }
    try { if ($Runner.Active) { $Runner.Stop() } } catch { }
    Throw-ProofFailure 'ready'
}
