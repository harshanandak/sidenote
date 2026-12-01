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
