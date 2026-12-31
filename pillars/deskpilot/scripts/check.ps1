param(
    [switch]$VerifyRelease,
    [switch]$FullRelease
)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot

function Invoke-Gate([string]$scriptPath, [string[]]$scriptArgs) {
    $global:LASTEXITCODE = 0
    if ($scriptArgs -and $scriptArgs.Length -gt 0) {
        & $scriptPath @scriptArgs
    } else {
        & $scriptPath
    }
    if ($global:LASTEXITCODE -and $global:LASTEXITCODE -ne 0) {
        exit $global:LASTEXITCODE
    }
}

Write-Host '=== DeskPilot Quality Gate (check.ps1) ===' -ForegroundColor Cyan

Invoke-Gate (Join-Path $PSScriptRoot 'audit-skills.ps1') @()
Invoke-Gate (Join-Path $PSScriptRoot 'audit-boundaries.ps1') @()

$global:LASTEXITCODE = 0
if ($FullRelease) {
    & (Join-Path $repoRoot 'build.ps1') -Test -FullRelease
} else {
    & (Join-Path $repoRoot 'build.ps1') -Test
}
if ($global:LASTEXITCODE -and $global:LASTEXITCODE -ne 0) { exit $global:LASTEXITCODE }

if ($VerifyRelease) {
    Invoke-Gate (Join-Path $PSScriptRoot 'verify-package.ps1') @()
}

Write-Host '=== ALL QUALITY GATES PASSED ===' -ForegroundColor Green
exit 0
