function Invoke-HexPreparationTool([string]$Image, [string[]]$Arguments, [string]$Directory, [int]$Limit) {
    $profile = Join-Path $Directory 'child-profile'
    $roaming = [IO.Directory]::CreateDirectory((Join-Path $profile 'AppData\Roaming')).FullName
    $local = [IO.Directory]::CreateDirectory((Join-Path $profile 'AppData\Local')).FullName
    $roots = @{ Profile = $profile; Roaming = $roaming; Local = $local
        Temp = $Directory; Cache = $Directory; Install = $Directory }
    $environment = Get-ProofEnvironment $roots
    # Pip compares this value to Windows os.devnull using case-sensitive equality.
    $environment.PIP_CONFIG_FILE = 'nul'
    $runner = [HexProofRunner]::new($Limit)
    try {
        # Capture uses a job deadline. Disposal terminates and drains any remaining children before the stage is removed.
        $reply = $runner.Capture($Image, $Arguments, $Directory, $environment, $runner.Overall)
        if ($reply.Exit -ne 0) { throw 'Preparation child exited unsuccessfully.' }
        Assert-HexPairEmpty $runner $runner.Overall
        $reply.Output
    } finally { $runner.Dispose() }
}
