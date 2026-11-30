function Invoke-HexPreparationTool([string]$Image, [string[]]$Arguments, [string]$Directory, [int]$Limit) {
    $roots = @{ Profile = $Directory; Roaming = $Directory; Local = $Directory
        Temp = $Directory; Cache = $Directory; Install = $Directory }
    $environment = Get-ProofEnvironment $roots
    $runner = [HexProofRunner]::new($Limit)
    try {
        # Capture uses a job deadline. Disposal terminates and drains any remaining children before the stage is removed.
        $reply = $runner.Capture($Image, $Arguments, $Directory, $environment, $runner.Overall)
        if ($reply.Exit -ne 0) { throw 'Preparation child exited unsuccessfully.' }
        Assert-HexPairEmpty $runner $runner.Overall
        $reply.Output
    } finally { $runner.Dispose() }
}
