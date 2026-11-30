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
