function Get-ProofStatusFieldPattern {
    'status|version|app_version|pid|meeting|capture|state|meeting\.state|capture\.state|model|id|preparing|listener|running|' +
        'language|installed|error|code|model\.id|model\.language|model\.installed|model\.preparing|listener\.running|json|model_id|status_exit|unknown'
}

function Get-ProofStatusField([string]$Message) {
    $fields = Get-ProofStatusFieldPattern
    $prefix = 'Invalid Hex reply property|Candidate manifest mismatch|Invalid manifest (?:null|Boolean|array|object)'
    if ($Message -cmatch "\A(?:$prefix): ($fields)\z") { return $Matches[1] }
    switch -CaseSensitive ($Message) {
        { $_ -cin 'Invalid Hex proof JSON.', 'Invalid Hex proof JSON BOM.', 'Duplicate Hex proof JSON property.' } { 'json' }
        'Invalid Hex model ID.' { 'model_id' }
        { $_ -cin 'Hex status exited unsuccessfully.', 'Hex not-running exit code mismatch.' } { 'status_exit' }
        default { 'unknown' }
    }
}

function Get-ProofRootCleanupReason([Exception]$Exception) {
    while ($Exception -is [Management.Automation.MethodInvocationException] -and $Exception.InnerException) {
        $Exception = $Exception.InnerException
    }
    if ($Exception -is [UnauthorizedAccessException]) { return 'access_denied' }
    if ($Exception -is [IO.PathTooLongException]) { return 'path_too_long' }
    if ($Exception -is [IO.DirectoryNotFoundException]) { return 'path_not_found' }
    if ($Exception -is [IO.FileNotFoundException]) { return 'file_not_found' }
    switch ($Exception.HResult) {
        0x80070005 { return 'access_denied' }
        0x80070020 { return 'sharing_violation' }
        0x80070091 { return 'not_empty' }
        0x800700CE { return 'path_too_long' }
        0x80070003 { return 'path_not_found' }
        0x80070002 { return 'file_not_found' }
        0x80070780 { return 'cant_access' }
        0x8007012F { return 'delete_pending' }
        0x8007007B { return 'invalid_name' }
    }
    if ($Exception -is [IO.IOException]) {
        switch ($Exception.HResult) {
            0x80070057 { return 'invalid_parameter' }
            0x80131620 { return 'io_generic' }
            default { return 'io_other' }
        }
    }
    if ($Exception -is [SystemException]) { return 'non_io' }
    return 'other'
}

function Get-ProofRootCleanupResidual([string]$Root) {
    $budget = @{ Remaining = 128 }
    $parts = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($name in 'inputs', 'venv', 'proof', 'child-profile') { $parts.Add($name, $name.Replace('-', '_')) }

    function Use-ProofCleanupOperation {
        if ($budget.Remaining -eq 0) { throw 'Cleanup observation budget exhausted.' }
        $budget.Remaining--
    }

    function Find-ProofCleanupResidual([string]$Directory, [int]$Depth, [string]$Part) {
        $first = 'none'
        Use-ProofCleanupOperation
        $entries = [IO.Directory]::EnumerateFileSystemEntries($Directory).GetEnumerator()
        try {
            while ($true) {
                Use-ProofCleanupOperation
                if (!$entries.MoveNext()) { break }
                if ($Depth -eq 16) { throw 'Cleanup observation depth exhausted.' }
                $entry = $entries.Current
                $childPart = $Part
                if ($Depth -eq 0) {
                    if (!$parts.TryGetValue([IO.Path]::GetFileName($entry), [ref]$childPart)) { $childPart = 'other' }
                    if ($first -ceq 'none') { $first = $childPart }
                }
                Use-ProofCleanupOperation
                $attrs = [IO.File]::GetAttributes($entry)
                if (($attrs -band [IO.FileAttributes]::ReparsePoint) -or !($attrs -band [IO.FileAttributes]::Directory)) { continue }
                if ($attrs -band [IO.FileAttributes]::ReadOnly) { return "$childPart.readonly_dir" }
                $found = Find-ProofCleanupResidual $entry ($Depth + 1) $childPart
                if ($found) { return $found }
            }
        } finally { $entries.Dispose() }
        if ($Depth -eq 0) { return "$first.unknown" }
    }

    try {
        Use-ProofCleanupOperation
        $attrs = [IO.File]::GetAttributes($Root)
    } catch [IO.DirectoryNotFoundException], [IO.FileNotFoundException] { return 'none.unknown' }
    catch { return 'unknown.unknown' }
    if (($attrs -band [IO.FileAttributes]::ReparsePoint) -or !($attrs -band [IO.FileAttributes]::Directory)) { return 'unknown.unknown' }
    if ($attrs -band [IO.FileAttributes]::ReadOnly) { return 'root.readonly_dir' }
    try { return (Find-ProofCleanupResidual $Root 0 'root') }
    catch { return 'unknown.unknown' }
}
