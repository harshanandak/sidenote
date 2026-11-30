#Requires -Version 7.2
if (!$IsWindows) { throw 'Hex proof processes require Windows.' }
Add-Type -Path (Join-Path $PSScriptRoot 'hex_proof_native.cs') -CompilerOptions '/unsafe'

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
    if ($Step -cnotin 'input', 'admit', 'stage', 'evidence', 'install', 'verify-install', 'start', 'ready',
        'quit', 'stopped', 'relaunch', 'probe', 'final', 'cleanup') { $Step = 'input' }
    throw "Hex pair qualification failed: $Step."
}

function Invoke-ProofCommand($Runner, $Image, [string[]]$Argv, $Directory, $Environment, [int]$Limit,
    [string]$Step, [long]$Until = $Runner.Overall) {
    try {
        $Runner.Capture($Image, $Argv, $Directory, $Environment, [Math]::Min($Until, $Runner.Deadline($Limit)))
    } catch { Throw-ProofFailure $Step }
}

# The classifier validates the typed reply before returning one of the three states.
function Wait-ProofReady($Runner, $Image, $Directory, $Environment, [int]$Limit, [int]$CommandLimit,
    [scriptblock]$Classify, [scriptblock]$ValidateLaunch) {
    $until = $Runner.Deadline($Limit)
    while ($Runner.Remaining($until)) {
        if ($ValidateLaunch) { & $ValidateLaunch }
        $reply = Invoke-ProofCommand $Runner $Image @('status', '--json') $Directory $Environment $CommandLimit 'ready' $until
        try { $state = & $Classify $reply } catch { break }
        if ($state -isnot [string]) { break }
        if ($state -ceq 'ready' -and $reply.Exit -eq 0 -and $Runner.Remaining($until)) { return $reply }
        if (!(($state -ceq 'preparing' -and $reply.Exit -eq 0) -or ($state -ceq 'not-running' -and $reply.Exit -eq 3))) { break }
        Start-Sleep -Milliseconds ([Math]::Min(50, $Runner.Remaining($until)))
    }
    try { if ($Runner.Active) { $Runner.Stop() } } catch { }
    Throw-ProofFailure 'ready'
}
