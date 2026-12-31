param(
    [Alias('WithWP')]
    [switch]$IncludeWp,
    [switch]$Both,
    [switch]$Offline = $true,
    [string]$SceneAssetsDir = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path

# 1. Build 100% pure-Rust native workspace (deskpilot-core, deskpilot-glass, deskpilot-scan,
#    deskpilot-wallpaper, deskpilot-host, deskpilot-console, deskpilot-setup — zero .NET / zero C++ toolchain)
$rustScript = Join-Path $root 'scripts\build-rust.ps1'
if (!(Test-Path -LiteralPath $rustScript)) {
    throw "Missing scripts\build-rust.ps1"
}
& $rustScript -Offline:$Offline
if ($LASTEXITCODE -ne 0) { throw "Rust workspace build failed with exit code $LASTEXITCODE" }

$nativeBinDir = Join-Path $root 'native\bin\x64'
$rustSetupStub = Join-Path $nativeBinDir 'deskpilot-setup.exe'
$consoleExe = Join-Path $nativeBinDir 'deskpilot-console.exe'
$hostExe = Join-Path $nativeBinDir 'deskpilot-host.exe'
$wallpaperExe = Join-Path $nativeBinDir 'deskpilot-wallpaper.exe'

foreach ($reqBin in @($rustSetupStub, $consoleExe, $hostExe, $wallpaperExe)) {
    if (!(Test-Path -LiteralPath $reqBin)) {
        throw "Missing pure-Rust release artifact: $reqBin"
    }
}

$installerStageDir = Join-Path $root 'installer'
New-Item -ItemType Directory -Force -Path $installerStageDir | Out-Null

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Build-DeskPilotInstaller {
    param([bool]$IncludeWp)
    $outSetup = Join-Path $root 'DeskPilot-Setup.exe'
    if ($IncludeWp) { $outSetup = Join-Path $root 'DeskPilot-Setup-WP.exe' }

    $payloadZip = Join-Path $installerStageDir ('payload-' + [guid]::NewGuid().ToString('N') + '.zip')
    try {
        $manifestEntries = New-Object System.Collections.Generic.List[string]
        $archive = [System.IO.Compression.ZipFile]::Open($payloadZip, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            # 1. Pure-Rust executables ONLY (zero .NET 8 runtime DLLs, zero C-ABI interop DLLs)
            #    deskpilot-console.exe MUST be renamed to DeskPilot.exe at ZIP root
            $bundledBins = @(
                @{ Src = $consoleExe;   Entry = 'DeskPilot.exe' },
                @{ Src = $hostExe;      Entry = 'deskpilot-host.exe' },
                @{ Src = $wallpaperExe; Entry = 'deskpilot-wallpaper.exe' }
            )
            foreach ($bin in $bundledBins) {
                [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                    $archive, $bin.Src, $bin.Entry, [System.IO.Compression.CompressionLevel]::Optimal)
                $manifestEntries.Add($bin.Entry)
            }

            # 2. Bundled lean native shader wallpapers
            $wpRoot = Join-Path $root 'wallpapers'
            if (Test-Path -LiteralPath $wpRoot) {
                foreach ($packDir in (Get-ChildItem -LiteralPath $wpRoot -Directory)) {
                    $allowed = @('shader.frag', 'project.json', 'bg_4k.jpg', 'bg.jpg', 'bg.png', 'ship_4k.png', 'ship.png', 'preview.jpg', 'preview.png')
                    if ($IncludeWp) { $allowed += 'index.html' }
                    foreach ($fn in $allowed) {
                        $fp = Join-Path $packDir.FullName $fn
                        if (Test-Path -LiteralPath $fp) {
                            $entryName = 'wallpapers/' + $packDir.Name + '/' + $fn
                            if ($fn -eq 'index.html' -and $packDir.Name -eq 'thousand_sunny_starry_sea') {
                                $html = [IO.File]::ReadAllText($fp).Replace('<script src="assets.js"></script>', '')
                                $writer = [IO.StreamWriter]::new($archive.CreateEntry($entryName).Open(), [System.Text.UTF8Encoding]::new($false))
                                try { $writer.Write($html) } finally { $writer.Dispose() }
                                $manifestEntries.Add($entryName)
                                continue
                            }
                            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                                $archive, $fp, $entryName, [System.IO.Compression.CompressionLevel]::Optimal)
                            $manifestEntries.Add($entryName)
                        }
                    }
                }
            }

            # 3. Optional WP edition pure-Rust Scene asset library ONLY (zero wallpaper64.exe / zero libcef.dll)
            if ($IncludeWp) {
                $assetsDir = $null
                $candidates = @()
                if (![string]::IsNullOrWhiteSpace($SceneAssetsDir)) { $candidates += $SceneAssetsDir }
                if (![string]::IsNullOrWhiteSpace($env:DESKPILOT_SCENE_ASSETS_DIR)) { $candidates += $env:DESKPILOT_SCENE_ASSETS_DIR }
                $candidates += (Join-Path $root 'assets\scene-assets')
                $candidates += (Join-Path $root 'DeskPilotRuntime\Renderer\assets')
                foreach ($cand in $candidates) {
                    if ((Test-Path -LiteralPath (Join-Path $cand 'shaders')) -and (Test-Path -LiteralPath (Join-Path $cand 'materials'))) {
                        $assetsDir = $cand
                        break
                    }
                }
                if (!$assetsDir) {
                    throw "Missing pure-Rust Scene asset library (requires shaders/ and materials/). Pass -SceneAssetsDir, set DESKPILOT_SCENE_ASSETS_DIR, or place assets under assets\scene-assets or DeskPilotRuntime\Renderer\assets."
                }

                $assetsDirNorm = $assetsDir.TrimEnd('\', '/')
                Write-Host ("Bundling lean pure-Rust Scene asset library ONLY (zero WE binaries) from: {0}" -f $assetsDirNorm) -ForegroundColor Cyan
                foreach ($file in (Get-ChildItem -LiteralPath $assetsDirNorm -Recurse -File)) {
                    $rel = 'DeskPilotRuntime/Renderer/assets/' + $file.FullName.Substring($assetsDirNorm.Length + 1).Replace('\', '/')
                    if ($rel -match '^DeskPilotRuntime/Renderer/assets/(datasets/|.*?/preview/)') { continue }
                    [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                        $archive, $file.FullName, $rel, [System.IO.Compression.CompressionLevel]::Optimal)
                    $manifestEntries.Add($rel)
                }
                $verEntry = 'DeskPilotRuntime/Renderer/version.json'
                $verWriter = [IO.StreamWriter]::new($archive.CreateEntry($verEntry).Open(), [System.Text.UTF8Encoding]::new($false))
                try { $verWriter.Write('{"version":"2.9.99-rust"}') } finally { $verWriter.Dispose() }
                $manifestEntries.Add($verEntry)
            }

            # 4. Write DeskPilotRuntime/app-manifest.txt recording all bundled payload paths for future upgrade diff cleanup
            $manifestEntries.Sort([StringComparer]::OrdinalIgnoreCase)
            $manifestWriter = [IO.StreamWriter]::new(
                $archive.CreateEntry('DeskPilotRuntime/app-manifest.txt').Open(),
                [System.Text.UTF8Encoding]::new($false))
            try {
                $manifestWriter.NewLine = "`n"
                $manifestWriter.Write(($manifestEntries -join "`n"))
            } finally {
                $manifestWriter.Dispose()
            }
        } finally {
            $archive.Dispose()
        }

        # 5. Assemble pure-Rust self-extracting installer:
        #    [deskpilot-setup.exe stub] + [payload.zip] + [DP_RUST_SETUP_V1 (16B) | offset (u64 LE) | len (u64 LE)]
        $stubBytes = [IO.File]::ReadAllBytes($rustSetupStub)
        $payloadInfo = Get-Item -LiteralPath $payloadZip
        [uint64]$payloadOffset = [uint64]$stubBytes.LongLength
        [uint64]$payloadLen = [uint64]$payloadInfo.Length
        $magicBytes = [System.Text.Encoding]::ASCII.GetBytes('DP_RUST_SETUP_V1')
        $offBytes = [BitConverter]::GetBytes($payloadOffset)
        $lenBytes = [BitConverter]::GetBytes($payloadLen)

        $outFs = [IO.File]::Create($outSetup)
        try {
            $outFs.Write($stubBytes, 0, $stubBytes.Length)
            $inFs = [IO.File]::OpenRead($payloadZip)
            try {
                $inFs.CopyTo($outFs)
            } finally {
                $inFs.Dispose()
            }
            $outFs.Write($magicBytes, 0, $magicBytes.Length)
            $outFs.Write($offBytes, 0, $offBytes.Length)
            $outFs.Write($lenBytes, 0, $lenBytes.Length)
        } finally {
            $outFs.Dispose()
        }

        $fi = Get-Item -LiteralPath $outSetup
        Write-Host ("Built pure-Rust SFX Installer: {0} ({1:N2} MB, stub {2:N1} KB, {3} payload files)" -f $fi.Name, ($fi.Length / 1MB), ($stubBytes.Length / 1KB), $manifestEntries.Count) -ForegroundColor Green
    } finally {
        if (Test-Path -LiteralPath $payloadZip) { Remove-Item -LiteralPath $payloadZip -Force -ErrorAction SilentlyContinue }
    }
}

if ($Both) {
    Build-DeskPilotInstaller $false
    Build-DeskPilotInstaller $true
} else {
    Build-DeskPilotInstaller ([bool]$IncludeWp)
}
