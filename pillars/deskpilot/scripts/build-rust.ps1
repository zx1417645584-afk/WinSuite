param(
    [switch]$Test,
    [switch]$Offline = $true,
    [ValidateSet('release', 'dev-release')]
    [string]$Profile = 'release'
)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$rustRoot = Join-Path $repoRoot 'rust'
$outDir = Join-Path $repoRoot 'native\bin\x64'

if (!(Test-Path -LiteralPath (Join-Path $rustRoot 'Cargo.toml'))) {
    throw "Missing rust\Cargo.toml at $rustRoot"
}

$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (!(Test-Path -LiteralPath $cargo)) {
    $cmd = Get-Command cargo -ErrorAction SilentlyContinue
    if ($cmd) { $cargo = $cmd.Source } else { throw 'Rust cargo.exe not found.' }
}

New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$pkgFlags = @('-p', 'deskpilot-core', '-p', 'deskpilot-glass', '-p', 'deskpilot-scan', '-p', 'deskpilot-wallpaper', '-p', 'deskpilot-setup', '-p', 'deskpilot-host', '-p', 'deskpilot-console')
$testFlags = @('--workspace')
if ($Offline) {
    $pkgFlags += '--offline'
    $testFlags += '--offline'
}

Push-Location $rustRoot
try {
    if ($Test) {
        $hasClippy = $false
        try {
            & $cargo clippy --version *> $null
            $hasClippy = ($LASTEXITCODE -eq 0)
        } catch {
            $hasClippy = $false
        }
        if ($hasClippy) {
            Write-Host 'Running Rust clippy check (7 self crates, -D warnings)...' -ForegroundColor Cyan
            & $cargo clippy --all-targets @pkgFlags -- -D warnings
            if ($LASTEXITCODE -ne 0) { throw "Rust cargo clippy (-D warnings) failed with exit code $LASTEXITCODE" }
        } else {
            Write-Host 'INFO  cargo-clippy component not installed for active toolchain; skipped ([workspace.lints.rust] warnings=deny enforced natively).' -ForegroundColor DarkGray
        }

        Write-Host 'Running Rust workspace unit tests (all 14 workspace crates)...' -ForegroundColor Cyan
        & $cargo test @testFlags
        if ($LASTEXITCODE -ne 0) { throw "Rust cargo test failed with exit code $LASTEXITCODE" }
    }

    if ($Profile -eq 'dev-release') {
        Write-Host 'Building DeskPilot Rust workspace (x64 dev-release, fast incremental, zero C++ toolchain)...' -ForegroundColor Cyan
        $buildArgs = @('build', '--profile', 'dev-release') + $pkgFlags
    } else {
        Write-Host 'Building DeskPilot Rust workspace (x64 Release, LTO, stripped, zero C++ toolchain)...' -ForegroundColor Cyan
        $buildArgs = @('build', '--release') + $pkgFlags
    }
    & $cargo @buildArgs
    if ($LASTEXITCODE -ne 0) { throw "Rust cargo build ($Profile) failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$relDir = Join-Path $rustRoot ("target\$Profile")
$artifacts = @(
    @{ Src = 'deskpilot_core.dll';       Dst = 'DeskPilot.NativeCore.dll' },
    @{ Src = 'deskpilot_glass.dll';      Dst = 'DeskPilot.NativeGlass.dll' },
    @{ Src = 'deskpilot_scan.dll';       Dst = 'DeskPilot.NativeScan.dll' },
    @{ Src = 'deskpilot-wallpaper.exe';  Dst = 'deskpilot-wallpaper.exe' },
    @{ Src = 'deskpilot-setup.exe';      Dst = 'deskpilot-setup.exe' },
    @{ Src = 'deskpilot-host.exe';       Dst = 'deskpilot-host.exe' },
    @{ Src = 'deskpilot-console.exe';    Dst = 'deskpilot-console.exe' }
)

foreach ($a in $artifacts) {
    $srcPath = Join-Path $relDir $a.Src
    if (!(Test-Path -LiteralPath $srcPath)) {
        throw "Expected Rust artifact missing: $srcPath"
    }
    $dstPath = Join-Path $outDir $a.Dst
    $sameHash = $false
    if (Test-Path -LiteralPath $dstPath) {
        $srcHash = (Get-FileHash -LiteralPath $srcPath -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash -LiteralPath $dstPath -Algorithm SHA256).Hash
        $sameHash = ($srcHash -eq $dstHash)
    }
    if ($sameHash) {
        $fi = Get-Item -LiteralPath $dstPath
        Write-Host ("  -> {0,-26} ({1:N1} KB, unchanged)" -f $fi.Name, ($fi.Length / 1KB)) -ForegroundColor DarkGray
    } else {
        Copy-Item -LiteralPath $srcPath -Destination $dstPath -Force
        $fi = Get-Item -LiteralPath $dstPath
        $fi.LastWriteTimeUtc = [DateTime]::UtcNow
        Write-Host ("  -> {0,-26} ({1:N1} KB)" -f $fi.Name, ($fi.Length / 1KB)) -ForegroundColor Green
    }
}
