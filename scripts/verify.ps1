$ErrorActionPreference = 'Stop'

# Windows PowerShell does not throw on a failing native executable by default.
function Invoke-AirSwitchCheck([string]$Program, [string[]]$Arguments) {
    Write-Output ">> $Program $Arguments"
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program $Arguments failed (exit $LASTEXITCODE)" }
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    Invoke-AirSwitchCheck cargo @('fmt', '--all', '--', '--check')
    Invoke-AirSwitchCheck cargo @('clippy', '--locked', '--all-targets', '--all-features', '--', '-D', 'warnings')
    Invoke-AirSwitchCheck cargo @('test', '--locked', '--all')
    Invoke-AirSwitchCheck cargo @('run', '--locked', '--example', 'check_ui')
    & (Join-Path $PSScriptRoot 'benchmark.ps1')
    if (Test-Path -LiteralPath '.git') { Invoke-AirSwitchCheck git @('diff', '--check', 'HEAD') }
    Write-Output 'PASS: AirSwitch checks completed.'
}
finally { Pop-Location }
