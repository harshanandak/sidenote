if (!('HexBoundedWorker' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'hex_bounded_worker.cs')
}
