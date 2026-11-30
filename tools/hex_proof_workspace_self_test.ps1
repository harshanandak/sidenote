$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'hex_proof_workspace.ps1')
$root = [IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP ([guid]::NewGuid()))).FullName
$source = Join-Path $PSScriptRoot 'hex_proof_fake.cs'
$image = Join-Path $root 'source Hex.exe'
function Assert($condition, $label) {
    if (!$condition) { throw "$label (exit=$script:workspaceExit, active=$($runner.Active), guards=$($work.Guards.Count))" }
}
function Reject($expected, [scriptblock]$operation) {
    try { $null = & $operation } catch {
        $errorValue = $_.Exception.GetBaseException()
        $observed = if ($expected -is [string]) { $errorValue.Message } else { $errorValue.HResult -band 0xffff }
        if ($errorValue -is [ComponentModel.Win32Exception] -and $expected -isnot [string]) { $observed = $errorValue.NativeErrorCode }
        Assert ($observed -cin $expected) "expected refusal $expected (observed=$observed)"
        return
    }
    Assert $false "operation succeeded instead of refusing with $expected"
}
function Case($name, [scriptblock]$body) {
    $runner = [HexProofRunner]::new(30000)
    $work = $null
    try {
        try {
            $work = Open-ProofWorkspace $root
            $script:workspaceExit = $null
            & $body
        } finally {
            $runner.Dispose()
            if ($work) { Close-ProofWorkspace $work }
        }
        "ok workspace.$name"
    } catch { "FAIL workspace.$name"; throw }
}
function Stage-Image {
    Copy-ProofInput $work $image 'fake Hex.exe' ([IO.FileInfo]::new($image).Length) $imageDigest
}
function Run($launch, [string[]]$argv) {
    $until = $runner.Deadline(5000)
    $child = Start-ProofProcess $runner @launch -Argv $argv -Until $until
    ($script:workspaceExit = Wait-ProofProcess $runner $child $until)
}

try {
    $compile = "Add-Type -Path '$($source.Replace("'", "''"))' -OutputType ConsoleApplication -OutputAssembly '$($image.Replace("'", "''"))' -ReferencedAssemblies System.dll,System.Web.Extensions.dll -ErrorAction Stop"
    & powershell.exe -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($compile)))
    Assert ($LASTEXITCODE -eq 0 -and [IO.File]::Exists($image)) "fixture compile (exit=$LASTEXITCODE)"
    $imageDigest = (Get-FileHash -LiteralPath $image -Algorithm SHA256).Hash
    Case root_in_checkout {
        Reject 'Proof root is in a protected tree.' { Resolve-ProofWorkRoot $PSScriptRoot }
    }
    Case root_in_profile {
        foreach ($folder in 'UserProfile', 'ApplicationData', 'LocalApplicationData') {
            $protected = Join-Path ([Environment]::GetFolderPath($folder, 'DoNotVerify').ToLowerInvariant()) 'reject-proof'
            Reject 'Proof root is in a protected tree.' { Resolve-ProofWorkRoot $protected }
        }
    }
    Case root_syntax {
        foreach ($bad in 'relative', "$root\..\other", '\\server\share', "\\?\$root", "$root.", "$($root):stream") {
            Reject 'Invalid proof path syntax.' { Resolve-ProofWorkRoot $bad }
        }
    }
    Case junction_in_chain {
        $null = [IO.Directory]::CreateDirectory((Join-Path $work.Run 'inside'))
        $link = Join-Path $root 'junction'
        $null = New-Item -ItemType Junction -Path $link -Target $work.Run
        try {
            Reject 'Reparse point in proof path.' { Resolve-ProofWorkRoot $link }
            Reject 'Reparse point in proof path.' { Resolve-ProofWorkRoot (Join-Path $link 'inside') }
        } finally { [IO.Directory]::Delete($link) }
    }
    Case junction_in_contents {
        $exe = Stage-Image
        $link = Join-Path $work.Run 'junction'
        $null = New-Item -ItemType Junction -Path $link -Target $work.Profile
        try { Reject 'Reparse point in proof contents.' { Get-ProofLaunch $work $exe } }
        finally { [IO.Directory]::Delete($link) }
    }
    Case existing_w {
        $reserved = [IO.Directory]::CreateDirectory((Join-Path $root 'existing')).FullName
        $marker = Join-Path $reserved 'keep.txt'
        [IO.File]::WriteAllText($marker, 'keep')
        Reject 183 { Open-ProofWorkspace $root 'existing' }
        $retained = [IO.File]::ReadAllText($marker)
        Assert ($retained -ceq 'keep' -and ![IO.Directory]::Exists((Join-Path $reserved 'run'))) "existing workspace preserved (marker length=$($retained.Length))"
    }
    Case children_writable {
        $exe = Stage-Image
        Assert (![IO.Directory]::Exists($work.Install)) 'installer destination initially missing'
        Assert ((Run (Get-ProofLaunch $work $exe) @(Get-ProofInstallerArgs $work)) -eq 0) 'fixture installed in explicit destination'
        $installed = [IO.File]::ReadAllText((Join-Path $work.Install 'installed'))
        Assert ($installed -ceq 'fixture' -and ![IO.File]::Exists((Join-Path $work.Install 'staged'))) "installer created and renamed a file (bytes=$($installed.Length))"
    }
    Case copy_input {
        $size = [IO.FileInfo]::new($image).Length
        Reject 'Proof input exceeds its size cap.' { Copy-ProofInput $work $image 'over.exe' ($size - 1) $imageDigest }
        Reject 'Proof file digest mismatch.' { Copy-ProofInput $work $image 'wrong.exe' $size ('0' * 64) }
        foreach ($rejected in 'over.exe', 'wrong.exe') {
            Assert (![IO.File]::Exists((Join-Path $work.Inputs $rejected))) 'rejected copy left no leaf'
        }
        $exe = Stage-Image
        Assert ($work.Guards.Count -eq 1 -and $work.Guards[$exe].Length -eq $size -and $exe -ine $image) "exact-size guarded copy (bytes=$($work.Guards[$exe].Length), expected=$size)"
    }
    Case seed_destination_bounds {
        $size = [IO.FileInfo]::new($image).Length
        $outside = [IO.Directory]::CreateDirectory((Join-Path $root 'outside-seed')).FullName
        Reject 'Proof destination is outside its workspace.' {
            Copy-ProofInput $work $image 'model.gguf' $size $imageDigest -Destination $outside -ExactSize
        }
        Assert (![IO.File]::Exists((Join-Path $outside 'model.gguf'))) 'outside destination was not written'
        Reject 'Proof file size mismatch.' {
            Copy-ProofInput $work $image 'short.gguf' ($size + 1) $imageDigest -Destination $work.Run -ExactSize
        }
        Assert (![IO.File]::Exists((Join-Path $work.Run 'short.gguf'))) 'short copy left no leaf'
        $link = Join-Path $work.Run 'seed-junction'
        $null = New-Item -ItemType Junction -Path $link -Target $outside
        try {
            Reject 'Reparse point in proof path.' {
                Copy-ProofInput $work $image 'model.gguf' $size $imageDigest -Destination $link -ExactSize
            }
            Assert (![IO.File]::Exists((Join-Path $outside 'model.gguf'))) 'junction target was not written'
        } finally { [IO.Directory]::Delete($link) }
    }
    Case seed_file_collision {
        $existing = Join-Path $work.Run 'model.gguf'
        [IO.File]::WriteAllText($existing, 'existing model')
        Reject @(80, 183) {
            Copy-ProofInput $work $image 'model.gguf' ([IO.FileInfo]::new($image).Length) $imageDigest -Destination $work.Run -ExactSize
        }
        Assert ([IO.File]::ReadAllText($existing) -ceq 'existing model' -and !$work.Guards.Count) 'CreateNew preserved the unguarded leaf'
    }
    Case file_guard {
        $exe = Stage-Image
        $moved = Join-Path $work.Inputs 'renamed.exe'
        Reject 'Proof image has no read guard.' { Get-ProofLaunch $work $image }
        Reject 32 { [IO.File]::Open($exe, 'Open', 'Write', 'ReadWrite, Delete').Dispose() }
        Reject @(5, 32) { [IO.File]::Delete($exe) }
        Reject @(5, 32) { [IO.File]::Move($exe, $moved) }
        $reader = [IO.File]::Open($exe, 'Open', 'Read', 'Read, Delete')
        try { Assert ($reader.Length -gt 0) "compatible reader opened (bytes=$($reader.Length))" }
        finally { $reader.Dispose() }
        Assert ((Run (Get-ProofLaunch $work $exe) @('exit', '0')) -eq 0) 'guarded image launched'
        $runner.Stop()
        Close-ProofWorkspace $work
        Reject 'Proof image has no read guard.' { Get-ProofLaunch $work $exe }
        [IO.File]::Open($exe, 'Open', 'Write', 'ReadWrite, Delete').Dispose()
        [IO.File]::Move($exe, $moved)
        [IO.File]::Delete($moved)
        Assert (![IO.File]::Exists($exe) -and ![IO.File]::Exists($moved)) 'same-target write, rename and delete succeeded after release'
    }
    Case exact_environment {
        $canaries = 'HEX_CANARY', 'SIDENOTE_CANARY', 'RUST_LOG', 'GITHUB_CANARY', 'ACTIONS_CANARY', 'RUNNER_CANARY'
        foreach ($key in $canaries) { [Environment]::SetEnvironmentVariable($key, 'parent') }
        $exe = Stage-Image
        $launch = Get-ProofLaunch $work $exe
        Assert ((Run $launch @(Get-ProofInstallerArgs $work)) -eq 0) 'installer environment inspected'
        $record = Get-Content -LiteralPath (Join-Path $work.Run 'inspect.json') -Raw | ConvertFrom-Json -AsHashtable
        $argsExpected = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER',
            "/DIR=$(Join-Path $work.Root 'profile\roaming\hex')", "/LOG=$(Join-Path $work.Root 'logs\setup.log')"
        Assert ($record.image -ceq $exe -and $record.directory -ceq (Join-Path $work.Root 'run') -and
            ($record.args -join [char]0) -ceq ($argsExpected -join [char]0)) "installer image, cwd and arguments (argc=$($record.args.Count))"
        Assert ($record.environment.Count -eq $launch.Environment.Count) "environment size (actual=$($record.environment.Count), expected=$($launch.Environment.Count))"
        foreach ($key in $launch.Environment.Keys) { Assert ($record.environment[$key] -ceq $launch.Environment[$key]) "explicit environment entry $key" }
        foreach ($key in $canaries) { Assert (!$record.environment.Contains($key)) "parent variable $key absent" }
        $isolated = @{
            USERPROFILE = 'profile'; APPDATA = 'profile\roaming'; LOCALAPPDATA = 'profile\local'; TEMP = 'tmp'; TMP = 'tmp'
            HEX_APPLICATION_SUPPORT_DIR = 'profile\roaming\hex'; HF_HUB_CACHE = 'profile\.cache\huggingface\hub'
        }
        foreach ($key in $isolated.Keys) { Assert ($record.environment[$key] -ceq (Join-Path $work.Root $isolated[$key])) "isolated environment entry $key" }
        Assert ($record.environment.HEX_DISABLE_UPDATES -ceq '1' -and !$record.environment.Contains('SIDENOTE_DATA_DIR')) 'installer updates disabled and probe state absent'
        $probe = Get-ProofLaunch $work $exe -Probe
        Assert ((Run $probe @('inspect')) -eq 0) 'probe environment inspected'
        $record = Get-Content -LiteralPath (Join-Path $work.Run 'inspect.json') -Raw | ConvertFrom-Json -AsHashtable
        $probePaths = @{ SIDENOTE_DATA_DIR = 'state'; SIDENOTE_HEX_DIR = 'meetings'; SIDENOTE_PEERS_DIR = 'peers'; SIDENOTE_UPDATE_FEED = 'feed' }
        foreach ($key in $probePaths.Keys) { Assert ($record.environment[$key] -ceq (Join-Path $work.Root $probePaths[$key])) "isolated probe entry $key" }
        Assert ($record.environment.Count -eq ($launch.Environment.Count + 5) -and
            $record.environment.SIDENOTE_LISTENER_TASK -ceq "Sidenote Hex proof $([IO.Path]::GetFileName($work.Root))") "exact probe additions (env count=$($record.environment.Count))"
    }
    Case escape_sweep {
        $exe = Stage-Image
        $launch = Get-ProofLaunch $work $exe
        $null = Start-ProofProcess $runner @launch -Argv @('sleep', '15000')
        Assert-NoProofEscapes $runner $work
        $info = [Diagnostics.ProcessStartInfo]::new($exe, 'sleep 15000')
        $info.CreateNoWindow = $true
        $info.WorkingDirectory = $launch.Directory
        $info.Environment.Clear()
        foreach ($key in $launch.Environment.Keys) { $info.Environment[$key] = $launch.Environment[$key] }
        $outside = [Diagnostics.Process]::Start($info)
        try {
            $escapes = $runner.FindEscapes($work.Root)
            Assert ($escapes.Length -eq 1 -and $escapes[0] -eq $outside.Id -and $runner.Active -ge 1) "only escaped image reported (count=$($escapes.Length), pid=$($outside.Id))"
            Reject 'Process escaped the proof job.' { Assert-NoProofEscapes $runner $work }
            Assert (!$outside.HasExited) 'escape detection left the external process running'
        } finally {
            if (!$outside.HasExited) { $outside.Kill() }
            try { Assert ($outside.WaitForExit(3000)) 'fixture terminated the outside process' }
            finally { $outside.Dispose() }
        }
    }
    Case breakaway_denied {
        Assert ($runner.LimitFlags -eq 0x2000 -and (Run (Get-ProofLaunch $work (Stage-Image)) @('breakaway')) -eq 0) "guarded child cannot break away (flags=$($runner.LimitFlags))"
    }
} finally { [IO.Directory]::Delete($root, $true) }
