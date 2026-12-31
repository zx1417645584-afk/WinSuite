param(
    [switch]$Test,
    [string]$TestFilter = '',
    [switch]$SkipNative,
    [switch]$FullRelease
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$iconPath = Join-Path $root 'assets\deskpilot.ico'
if (!(Test-Path -LiteralPath $iconPath)) {
    & (Join-Path $root 'scripts\generate-icon.ps1')
}

$dotnet = 'C:\Program Files\dotnet\dotnet.exe'
if (!(Test-Path -LiteralPath $dotnet)) {
    $cmd = Get-Command dotnet -ErrorAction SilentlyContinue
    if ($cmd) { $dotnet = $cmd.Source } else { throw '.NET 8 SDK (dotnet.exe) not found.' }
}

function Test-CanSkipRestore([string]$csprojPath, [string[]]$extraProjectPaths = @()) {
    $projDir = Split-Path -Parent $csprojPath
    $assetsPath = Join-Path $projDir 'obj\project.assets.json'
    if (!(Test-Path -LiteralPath $assetsPath)) { return $false }
    $assetsTime = (Get-Item -LiteralPath $assetsPath).LastWriteTimeUtc
    if ($assetsTime -le (Get-Item -LiteralPath $csprojPath).LastWriteTimeUtc) { return $false }
    foreach ($extra in $extraProjectPaths) {
        if ((Test-Path -LiteralPath $extra) -and ($assetsTime -le (Get-Item -LiteralPath $extra).LastWriteTimeUtc)) {
            return $false
        }
    }
    return $true
}

# 1. Build pure-Rust native workspace (static CRT / zero C++ toolchain or external runtime deps)
if (!$SkipNative) {
    $rustScript = Join-Path $root 'scripts\build-rust.ps1'
    if (Test-Path -LiteralPath $rustScript) {
        if ($Test) {
            if ($FullRelease) {
                & $rustScript -Test -Profile release
            } else {
                & $rustScript -Test -Profile dev-release
            }
        } else {
            & $rustScript -Profile release
        }
        if ($LASTEXITCODE -ne 0) {
            throw "Rust workspace build failed with exit code $LASTEXITCODE"
        }
    }
}

if ($Test) {
    $testProj = Join-Path $root 'tests\DeskPilot.Tests.csproj'
    $dotnetBuildArgs = @('build', $testProj, '-c', 'Release', '-v', 'minimal')
    if (Test-CanSkipRestore $testProj @((Join-Path $root 'DeskPilot.csproj'))) {
        $dotnetBuildArgs += '--no-restore'
    }
    & $dotnet @dotnetBuildArgs
    if ($LASTEXITCODE -ne 0) {
        throw "dotnet test build failed with exit code $LASTEXITCODE"
    }
    $testExe = Join-Path $root 'tests\bin\Release\net8.0-windows10.0.19041.0\win-x64\DeskPilot.Tests.exe'
    $fi = Get-Item -LiteralPath $testExe
    Write-Host ("Built {0} (.NET 8 x64, {1:N1} KB)" -f $fi.Name, ($fi.Length / 1KB))
    if (![string]::IsNullOrWhiteSpace($TestFilter)) {
        & $testExe '--filter' $TestFilter
    } else {
        & $testExe
    }
    if ($LASTEXITCODE -ne 0) { throw "Tests failed: $LASTEXITCODE" }
    exit 0
}

$appProj = Join-Path $root 'DeskPilot.csproj'
$dotnetBuildArgs = @('build', $appProj, '-c', 'Release', '-v', 'minimal')
if (Test-CanSkipRestore $appProj) {
    $dotnetBuildArgs += '--no-restore'
}
& $dotnet @dotnetBuildArgs
if ($LASTEXITCODE -ne 0) {
    throw "dotnet build failed with exit code $LASTEXITCODE"
}
$outDir = Join-Path $root 'bin\Release\net8.0-windows10.0.19041.0\win-x64'
$outExe = Join-Path $outDir 'DeskPilot.exe'
$outDll = Join-Path $outDir 'DeskPilot.dll'
$fiExe = Get-Item -LiteralPath $outExe
$fiDll = Get-Item -LiteralPath $outDll
Write-Host ("Built {0} (.NET 8 x64, apphost {1:N1} KB + app {2:N1} KB) -> {3}" -f $fiExe.Name, ($fiExe.Length / 1KB), ($fiDll.Length / 1KB), $outDir)
