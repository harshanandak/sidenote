. (Join-Path $PSScriptRoot 'hex_proof_runner.ps1')

function Test-ProofUnder([string]$Path, [string]$Parent) {
    $parentPath = $Parent.TrimEnd('\')
    $Path.TrimEnd('\').Equals($parentPath, [StringComparison]::OrdinalIgnoreCase) -or
        $Path.StartsWith("$parentPath\", [StringComparison]::OrdinalIgnoreCase)
}

function Assert-ProofPathSyntax([string]$Path) {
    if ($Path -cnotmatch '^[A-Za-z]:\\' -or $Path.Substring(2).Contains(':') -or
        $Path -match '[ .](\\|$)' -or [IO.Path]::GetFullPath($Path) -ine $Path) {
        throw 'Invalid proof path syntax.'
    }
}

function Assert-ProofChain([string]$Path) {
    for ($entry = $Path; $entry; $entry = [IO.Path]::GetDirectoryName($entry)) {
        if ([IO.File]::GetAttributes($entry) -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Reparse point in proof path.'
        }
    }
}

function Assert-ProofNamespace([string]$Path) {
    Assert-ProofChain $Path
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($Path)
    while ($pending.Count) {
        $entry = $pending.Pop()
        $attributes = [IO.File]::GetAttributes($entry)
        if ($attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse point in proof contents.' }
        if ($attributes -band [IO.FileAttributes]::Directory) {
            foreach ($child in [IO.Directory]::EnumerateFileSystemEntries($entry)) { $pending.Push($child) }
        }
    }
}

function Resolve-ProofWorkRoot([string]$WorkRoot) {
    Assert-ProofPathSyntax $WorkRoot
    $protected = @([IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..')))
    $protected += 'UserProfile', 'ApplicationData', 'LocalApplicationData' | ForEach-Object {
        [Environment]::GetFolderPath($_, 'DoNotVerify')
    }
    foreach ($parent in $protected) {
        if (!$parent -or (Test-ProofUnder $WorkRoot $parent)) { throw 'Proof root is in a protected tree.' }
    }
    Assert-ProofPathSyntax $env:RUNNER_TEMP
    if (![IO.Directory]::Exists($WorkRoot)) { throw 'Proof root must be a directory.' }
    Assert-ProofChain $env:RUNNER_TEMP
    Assert-ProofChain $WorkRoot
    $root = [HexProofRunner]::CanonicalDirectory($WorkRoot)
    Assert-ProofPathSyntax $root
    foreach ($parent in $protected) {
        if ([IO.Directory]::Exists($parent) -and (Test-ProofUnder $root ([HexProofRunner]::CanonicalDirectory($parent)))) {
            throw 'Proof root is in a protected tree.'
        }
    }
    if (!(Test-ProofUnder $root ([HexProofRunner]::CanonicalDirectory($env:RUNNER_TEMP)))) { throw 'Proof root is outside RUNNER_TEMP.' }
    $root
}

function Open-ProofWorkspace([string]$WorkRoot, [string]$Leaf = [guid]::NewGuid().ToString('N'), [hashtable]$WorkspaceAcquisition) {
    $parent = Resolve-ProofWorkRoot $WorkRoot
    if ($Leaf -cnotmatch '\A[a-zA-Z0-9-]+\z') { throw 'Invalid proof workspace name.' }
    $root = Join-Path $parent $Leaf
    [HexProofRunner]::CreateWorkspace($root)
    # Record ownership before creating the workspace subdirectories.
    if ($null -ne $WorkspaceAcquisition) { $WorkspaceAcquisition.Root = $root }
    $work = @{
        Root = $root; Run = Join-Path $root 'run'; Inputs = Join-Path $root 'inputs'; Logs = Join-Path $root 'logs'
        Profile = Join-Path $root 'profile'; Roaming = Join-Path $root 'profile\roaming'; Local = Join-Path $root 'profile\local'
        Cache = Join-Path $root 'profile\.cache\huggingface\hub'; Temp = Join-Path $root 'tmp'
        Install = Join-Path $root 'profile\roaming\hex'
        Guards = [Collections.Generic.Dictionary[string, IO.FileStream]]::new([StringComparer]::OrdinalIgnoreCase)
    }
    foreach ($name in 'Run', 'Inputs', 'Logs', 'Roaming', 'Local', 'Cache', 'Temp') {
        $null = [IO.Directory]::CreateDirectory($work[$name])
    }
    $work
}

function Open-ProofFile($Work, [string]$Path, [long]$Cap, [string]$Expected, [switch]$ExactSize) {
    Assert-ProofPathSyntax $Path
    if (!(Test-ProofUnder $Path $Work.Root)) { throw 'Proof file is outside its workspace.' }
    Assert-ProofChain $Path
    $guard = [IO.File]::OpenRead($Path)
    try {
        if ($guard.Length -gt $Cap) { throw 'Proof file exceeds its size cap.' }
        if ($ExactSize -and $guard.Length -ne $Cap) { throw 'Proof file size mismatch.' }
        $sha = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($guard))
        if ($sha -ine $Expected) { throw 'Proof file digest mismatch.' }
        $guard.Position = 0
        $Work.Guards.Add($Path, $guard)
    } catch { $guard.Dispose(); throw }
    $Path
}

function Copy-ProofInput($Work, [string]$Source, [string]$Name, [long]$Cap, [string]$Expected,
    [string]$Destination = $Work.Inputs, [switch]$ExactSize) {
    if ($Name -cne [IO.Path]::GetFileName($Name) -or !$Name -or $Cap -lt 0) { throw 'Invalid proof input.' }
    Assert-ProofPathSyntax $Destination
    if (!(Test-ProofUnder $Destination $Work.Root)) { throw 'Proof destination is outside its workspace.' }
    $path = [IO.Path]::Combine($Destination, $Name)
    Assert-ProofPathSyntax $path
    Assert-ProofChain $Destination
    $created = $false
    try {
        $inputFile = [IO.File]::OpenRead($Source)
        try {
            $outputFile = [IO.File]::Open($path, 'CreateNew', 'Write', 'None')
            $created = $true
            try {
                $buffer = [byte[]]::new(65536)
                while (($read = $inputFile.Read($buffer, 0, $buffer.Length))) {
                    if ($outputFile.Position + $read -gt $Cap) { throw 'Proof input exceeds its size cap.' }
                    $outputFile.Write($buffer, 0, $read)
                }
            } finally { $outputFile.Dispose() }
        } finally { $inputFile.Dispose() }
        Open-ProofFile $Work $path $Cap $Expected -ExactSize:$ExactSize
    } catch {
        if ($created) { [IO.File]::Delete($path) }
        throw
    }
}

function Close-ProofWorkspace($Work) {
    foreach ($guard in $Work.Guards.Values) { $guard.Dispose() }
    $Work.Guards.Clear()
}

function Clear-ProofShellDirectoryReadOnly([string]$WorkspaceRoot) {
    Assert-ProofPathSyntax $WorkspaceRoot
    $menu = Join-Path $WorkspaceRoot 'profile\AppData\Roaming\Microsoft\Windows\Start Menu'
    $programs = Join-Path $menu 'Programs'
    $chain = [Collections.Generic.Stack[string]]::new()
    for ($path = $programs; $path; $path = [IO.Path]::GetDirectoryName($path)) { $chain.Push($path) }

    # Validate from the volume root before changing either directory.
    $attributes = @{}
    while ($chain.Count) {
        $path = $chain.Pop()
        try { $flags = [IO.File]::GetAttributes($path) }
        catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { break }
        if (($flags -band [IO.FileAttributes]::ReparsePoint) -or !($flags -band [IO.FileAttributes]::Directory)) {
            throw 'Invalid proof shell directory.'
        }
        if ($path -cin $menu, $programs) { $attributes[$path] = $flags }
    }
    $readOnly = [IO.FileAttributes]::ReadOnly
    foreach ($path in $programs, $menu) {
        if ($attributes.ContainsKey($path) -and ($attributes[$path] -band $readOnly)) {
            [IO.File]::SetAttributes($path, ($attributes[$path] -band (-bnot $readOnly)))
        }
    }
}

function Get-ProofEnvironment($Work, [switch]$Probe) {
    $windows = [Environment]::GetFolderPath('Windows')
    $block = @{
        SystemRoot = $windows; windir = $windows
        PATH = "$windows\System32;$windows;$windows\System32\Wbem;$windows\System32\WindowsPowerShell\v1.0"
        USERPROFILE = $Work.Profile; APPDATA = $Work.Roaming; LOCALAPPDATA = $Work.Local; TEMP = $Work.Temp; TMP = $Work.Temp
        HEX_APPLICATION_SUPPORT_DIR = $Work.Install; HEX_DISABLE_UPDATES = '1'; HF_HUB_CACHE = $Work.Cache
    }
    foreach ($key in 'SystemDrive', 'ComSpec', 'PATHEXT', 'NUMBER_OF_PROCESSORS', 'PROCESSOR_ARCHITECTURE', 'OS',
        'USERNAME', 'USERDOMAIN', 'COMPUTERNAME', 'ProgramFiles', 'ProgramFiles(x86)', 'ProgramW6432',
        'CommonProgramFiles', 'CommonProgramFiles(x86)', 'CommonProgramW6432', 'ALLUSERSPROFILE') {
        if ($value = [Environment]::GetEnvironmentVariable($key)) { $block[$key] = $value }
    }
    if ($Probe) {
        $block.SIDENOTE_DATA_DIR = Join-Path $Work.Root 'state'
        $block.SIDENOTE_HEX_DIR = Join-Path $Work.Root 'meetings'
        $block.SIDENOTE_PEERS_DIR = Join-Path $Work.Root 'peers'
        $block.SIDENOTE_UPDATE_FEED = Join-Path $Work.Root 'feed'
        $block.SIDENOTE_LISTENER_TASK = "Sidenote Hex proof $([IO.Path]::GetFileName($Work.Root))"
    }
    $block
}

function Get-ProofLaunch($Work, [string]$Image, [switch]$Probe) {
    if (!$Work.Guards.ContainsKey($Image) -or !$Work.Guards[$Image].CanRead) { throw 'Proof image has no read guard.' }
    Assert-ProofNamespace $Work.Root
    @{ Image = $Image; Directory = $Work.Run; Environment = Get-ProofEnvironment $Work -Probe:$Probe }
}

function Get-ProofInstallerArgs($Work) {
    '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER',
        "/DIR=$($Work.Install)", "/LOG=$(Join-Path $Work.Logs 'setup.log')"
}

function Assert-NoProofEscapes($Runner, $Work) {
    if ($Runner.FindEscapes($Work.Root).Length) { throw 'Process escaped the proof job.' }
}
