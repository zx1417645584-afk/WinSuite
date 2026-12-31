param([switch]$IncludeWpOptional)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$errors = New-Object System.Collections.Generic.List[string]

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.Drawing

function Assert-NativePe64Binary(
    [string]$exePath,
    [string]$displayLabel,
    [string]$expectedDescKeyword,
    [string[]]$expectedOriginalFilenames = @(),
    [bool]$requireIcon = $true
) {
    if (!(Test-Path -LiteralPath $exePath)) {
        $errors.Add("Missing binary for PE64 probe: $displayLabel")
        return
    }

    # 1. Verify PE64 (PE32+ AMD64) header, non-CLR native status (CLR DataDirectory RVA == 0), and Win32 Resource directory
    $fs = [IO.File]::OpenRead($exePath)
    try {
        if ($fs.Length -lt 64) {
            $errors.Add("$displayLabel is too small to be a valid PE64 executable ($($fs.Length) B)")
            return
        }
        $dos = New-Object byte[] 64
        if ($fs.Read($dos, 0, 64) -ne 64 -or $dos[0] -ne 0x4D -or $dos[1] -ne 0x5A) {
            $errors.Add("$displayLabel missing DOS 'MZ' header signature")
            return
        }
        $peOffset = [BitConverter]::ToInt32($dos, 0x3C)
        if ($peOffset -le 0 -or ($peOffset + 24 + 112) -gt $fs.Length) {
            $errors.Add("$displayLabel has invalid PE header offset ($peOffset)")
            return
        }
        [void]$fs.Seek($peOffset, [IO.SeekOrigin]::Begin)
        $peHdr = New-Object byte[] 24
        if ($fs.Read($peHdr, 0, 24) -ne 24 -or $peHdr[0] -ne 0x50 -or $peHdr[1] -ne 0x45 -or $peHdr[2] -ne 0x00 -or $peHdr[3] -ne 0x00) {
            $errors.Add("$displayLabel missing 'PE\0\0' signature at offset $peOffset")
            return
        }
        $machine = [BitConverter]::ToUInt16($peHdr, 4)
        if ($machine -ne 0x8664) {
            $errors.Add(("$displayLabel expected x64 AMD64 machine (0x8664), actual 0x{0:X4}" -f $machine))
        }
        $optSize = [BitConverter]::ToUInt16($peHdr, 20)
        if ($optSize -lt 112 -or ($peOffset + 24 + $optSize) -gt $fs.Length) {
            $errors.Add("$displayLabel has truncated PE Optional Header (SizeOfOptionalHeader=$optSize)")
            return
        }
        $opt = New-Object byte[] $optSize
        if ($fs.Read($opt, 0, $optSize) -ne $optSize) {
            $errors.Add("$displayLabel failed reading PE Optional Header")
            return
        }
        $optMagic = [BitConverter]::ToUInt16($opt, 0)
        if ($optMagic -ne 0x020B) {
            $errors.Add(("$displayLabel expected PE32+/PE64 optional magic (0x020B), actual 0x{0:X4}" -f $optMagic))
            return
        }
        $numRvaAndSizes = [BitConverter]::ToUInt32($opt, 108)
        # DataDirectory[14] (offset 112 + 14*8 = 224) is CLR Runtime Header (COM Descriptor)
        if ($numRvaAndSizes -gt 14 -and $optSize -ge 232) {
            $clrRva = [BitConverter]::ToUInt32($opt, 224)
            $clrSize = [BitConverter]::ToUInt32($opt, 228)
            if ($clrRva -ne 0 -or $clrSize -ne 0) {
                $errors.Add("$displayLabel has non-zero CLR DataDirectory (RVA=$clrRva, Size=$clrSize); expected native pure-Rust PE64, not .NET managed assembly")
            }
        }
        # DataDirectory[2] (offset 112 + 2*8 = 128) is Win32 Resource Table
        if ($numRvaAndSizes -gt 2 -and $optSize -ge 136) {
            $resRva = [BitConverter]::ToUInt32($opt, 128)
            $resSize = [BitConverter]::ToUInt32($opt, 132)
            if ($resRva -eq 0 -or $resSize -eq 0) {
                $errors.Add("$displayLabel missing embedded Win32 PE resource directory (RVA=$resRva, Size=$resSize)")
            }
        } else {
            $errors.Add("$displayLabel optional header does not expose Win32 PE resource directory")
        }
    } finally {
        $fs.Dispose()
    }

    # 2. Verify Windows FileVersionInfo metadata (FileDescription, ProductName, OriginalFilename, FileVersion)
    $vi = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($exePath)
    if ([string]::IsNullOrWhiteSpace($vi.FileDescription) -or ($vi.FileDescription -notlike "*$expectedDescKeyword*")) {
        $errors.Add("$displayLabel missing expected Windows FileDescription containing '$expectedDescKeyword' (actual: '$($vi.FileDescription)')")
    }
    if ([string]::IsNullOrWhiteSpace($vi.ProductName) -or ($vi.ProductName -notlike '*DeskPilot*')) {
        $errors.Add("$displayLabel missing expected Windows ProductName containing 'DeskPilot' (actual: '$($vi.ProductName)')")
    }
    if ([string]::IsNullOrWhiteSpace($vi.FileVersion)) {
        $errors.Add("$displayLabel missing Windows FileVersion metadata")
    }
    if ($expectedOriginalFilenames.Count -gt 0) {
        $origMatched = $false
        if (![string]::IsNullOrWhiteSpace($vi.OriginalFilename)) {
            foreach ($cand in $expectedOriginalFilenames) {
                if ($vi.OriginalFilename -ieq $cand) { $origMatched = $true; break }
            }
        }
        if (!$origMatched) {
            $errors.Add("$displayLabel unexpected OriginalFilename '$($vi.OriginalFilename)' (expected one of: $($expectedOriginalFilenames -join ', '))")
        }
    }

    # 3. Verify embedded Windows PE icon resource
    if ($requireIcon) {
        try {
            $ic = [System.Drawing.Icon]::ExtractAssociatedIcon($exePath)
            if ($null -eq $ic -or $ic.Width -le 0) {
                $errors.Add("$displayLabel missing embedded Windows PE icon")
            } else {
                $ic.Dispose()
            }
        } catch {
            $errors.Add("$displayLabel icon extraction probe failed: $($_.Exception.Message)")
        }
    }
}

function Inspect-NativeExeArtifact(
    [string]$exePath,
    [long]$minBytes,
    [string]$expectedDescKeyword,
    [string[]]$expectedOriginalFilenames = @()
) {
    if (!(Test-Path -LiteralPath $exePath)) {
        $errors.Add("Missing artifact: $(Split-Path -Leaf $exePath)")
        return $null
    }
    $fi = Get-Item -LiteralPath $exePath
    if ($fi.Length -lt $minBytes) {
        $errors.Add("$($fi.Name) size $($fi.Length) B is smaller than expected minimum $minBytes B")
    }
    $hash = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash
    Assert-NativePe64Binary $exePath $fi.Name $expectedDescKeyword $expectedOriginalFilenames $true
    return [PSCustomObject]@{
        File = $fi.Name
        SizeMB = [Math]::Round($fi.Length / 1MB, 2)
        SHA256 = $hash
    }
}

$forbiddenLegacy = @(
    # Legacy WE / CEF binaries
    'wallpaper64.exe', 'wallpaper32.exe', 'libcef.dll', 'scenescript64.dll', 'webwallpaper64.exe', 'webwallpaper32.exe',
    # Legacy .NET 8 runtime & managed outputs (pure-Rust installer must ship zero CLR/WPF runtime)
    'coreclr.dll', 'clrjit.dll', 'DeskPilot.dll', 'DeskPilot.runtimeconfig.json', 'DeskPilot.deps.json',
    'wpfgfx_cor3.dll', 'hostfxr.dll', 'hostpolicy.dll',
    # Legacy C-ABI interop DLLs (kept only for in-repo .NET tests, never bundled in pure-Rust SFX)
    'DeskPilot.NativeCore.dll', 'DeskPilot.NativeGlass.dll', 'DeskPilot.NativeScan.dll'
)

function Try-ReadRustSetupTrailer([string]$exePath) {
    $fs = [IO.File]::OpenRead($exePath)
    try {
        if ($fs.Length -lt 32) { return $null }
        [void]$fs.Seek(-32, [IO.SeekOrigin]::End)
        $footer = New-Object byte[] 32
        $read = $fs.Read($footer, 0, 32)
        if ($read -ne 32) { return $null }
        $magic = [Text.Encoding]::ASCII.GetString($footer, 0, 16)
        if ($magic -ne 'DP_RUST_SETUP_V1') { return $null }
        $off = [BitConverter]::ToInt64($footer, 16)
        $len = [BitConverter]::ToInt64($footer, 24)
        if ($off -le 0 -or $len -le 0 -or ($off + $len) -gt ($fs.Length - 32)) {
            $errors.Add("$(Split-Path -Leaf $exePath) has corrupted DP_RUST_SETUP_V1 trailer bounds")
            return $null
        }
        return @{ Offset = $off; Length = $len }
    } finally {
        $fs.Dispose()
    }
}

function Inspect-ZipStreamEntries(
    [IO.Stream]$zipStream,
    [string]$label,
    [string[]]$requiredEntries,
    [string[]]$requiredPrefixes,
    [bool]$allowManagedWe = $false
) {
    $zipStream.Position = 0
    $za = New-Object System.IO.Compression.ZipArchive($zipStream, [System.IO.Compression.ZipArchiveMode]::Read, $true)
    try {
        $entrySet = New-Object System.Collections.Generic.HashSet[string]([StringComparer]::OrdinalIgnoreCase)
        foreach ($e in $za.Entries) {
            $norm = $e.FullName.Replace('\', '/')
            [void]$entrySet.Add($norm)
            $leaf = Split-Path -Leaf $e.FullName
            if (!$allowManagedWe -and ($forbiddenLegacy -contains $leaf)) {
                $errors.Add("$label still contains forbidden legacy WE/CEF/.NET/C-ABI file '$($e.FullName)'")
            }
            if ($norm -ieq 'DeskPilotRuntime/Renderer/config.json') {
                $errors.Add("$label must not bundle user renderer config.json (risks overwriting user state on upgrade)")
            }
        }
        foreach ($reqEntry in $requiredEntries) {
            if (!$entrySet.Contains($reqEntry)) {
                $errors.Add("$label missing required entry '$reqEntry'")
            }
        }
        foreach ($pfx in $requiredPrefixes) {
            $foundPrefix = $false
            foreach ($item in $entrySet) {
                if ($item.StartsWith($pfx, [StringComparison]::OrdinalIgnoreCase)) { $foundPrefix = $true; break }
            }
            if (!$foundPrefix) {
                $errors.Add("$label missing required prefix '$pfx'")
            }
        }
    } finally { $za.Dispose() }
}

function Inspect-UnpackedPayloadPeBinaries([IO.Stream]$zipStream, [string]$label) {
    $tempProbeDir = Join-Path ([IO.Path]::GetTempPath()) ('dp-verify-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $tempProbeDir | Out-Null
    try {
        $zipStream.Position = 0
        $za = New-Object System.IO.Compression.ZipArchive($zipStream, [System.IO.Compression.ZipArchiveMode]::Read, $true)
        try {
            $targets = @(
                @{ Entry = 'DeskPilot.exe';      ExpectedOrig = @('DeskPilot.exe', 'deskpilot-console.exe') },
                @{ Entry = 'deskpilot-host.exe'; ExpectedOrig = @('deskpilot-host.exe') }
            )
            foreach ($t in $targets) {
                $entry = $null
                foreach ($e in $za.Entries) {
                    if ($e.FullName.Replace('\', '/') -ieq $t.Entry) { $entry = $e; break }
                }
                if ($null -eq $entry) { continue }
                $dstPath = Join-Path $tempProbeDir $t.Entry
                $inStream = $entry.Open()
                try {
                    $outStream = [IO.File]::Create($dstPath)
                    try {
                        $inStream.CopyTo($outStream)
                    } finally {
                        $outStream.Dispose()
                    }
                } finally {
                    $inStream.Dispose()
                }
                Assert-NativePe64Binary $dstPath ("$label/$($t.Entry)") 'DeskPilot' $t.ExpectedOrig $true
            }
        } finally {
            $za.Dispose()
        }
    } finally {
        if (Test-Path -LiteralPath $tempProbeDir) {
            Remove-Item -LiteralPath $tempProbeDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

function Inspect-InstallerArtifact([string]$exePath, [long]$minBytes, [bool]$isWp) {
    if (!(Test-Path -LiteralPath $exePath)) {
        $errors.Add("Missing artifact: $(Split-Path -Leaf $exePath)")
        return $null
    }
    $fi = Get-Item -LiteralPath $exePath
    if ($fi.Length -lt $minBytes) {
        $errors.Add("$($fi.Name) size $($fi.Length) B is smaller than expected minimum $minBytes B")
    }
    $hash = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash

    $trailer = Try-ReadRustSetupTrailer $exePath
    if ($trailer -ne $null) {
        # Pure-Rust deskpilot-setup self-extracting trailer format
        $fs = [IO.File]::OpenRead($exePath)
        try {
            [void]$fs.Seek($trailer.Offset, [IO.SeekOrigin]::Begin)
            $buf = New-Object byte[] $trailer.Length
            $tot = 0
            while ($tot -lt $trailer.Length) {
                $n = $fs.Read($buf, $tot, [int]($trailer.Length - $tot))
                if ($n -le 0) { break }
                $tot += $n
            }
            $ms = New-Object IO.MemoryStream(,$buf)
            try {
                $reqEntries = @('DeskPilot.exe', 'deskpilot-host.exe', 'deskpilot-wallpaper.exe', 'DeskPilotRuntime/app-manifest.txt')
                $reqPrefixes = @('wallpapers/')
                if ($isWp) {
                    $reqEntries += 'DeskPilotRuntime/Renderer/version.json'
                    $reqPrefixes += @('DeskPilotRuntime/Renderer/assets/shaders/', 'DeskPilotRuntime/Renderer/assets/materials/')
                }
                $zipLabel = "$($fi.Name) [DP_RUST_SETUP_V1]"
                Inspect-ZipStreamEntries $ms $zipLabel $reqEntries $reqPrefixes $false
                Inspect-UnpackedPayloadPeBinaries $ms $zipLabel
            } finally {
                $ms.Dispose()
            }
        } finally {
            $fs.Dispose()
        }

        # Verify PE64 native header, non-CLR status, Windows PE icon & FileVersionInfo on pure-Rust SFX installer
        Assert-NativePe64Binary $exePath $fi.Name 'DeskPilot' @('DeskPilot-Setup.exe', 'deskpilot-setup.exe') $true

        # Headless --verify-self exit code probe
        $p = Start-Process -FilePath $exePath -ArgumentList '--verify-self' -NoNewWindow -PassThru -Wait
        if ($p.ExitCode -ne 0) {
            $errors.Add("$($fi.Name) --verify-self returned exit code $($p.ExitCode)")
        }
    } else {
        $errors.Add("$($fi.Name) missing required pure-Rust DP_RUST_SETUP_V1 trailer (legacy .NET SetupProgram.exe is no longer supported)")
    }

    return [PSCustomObject]@{
        File = $fi.Name
        SizeMB = [Math]::Round($fi.Length / 1MB, 2)
        SHA256 = $hash
    }
}

$results = New-Object System.Collections.Generic.List[object]

# 1. Headless native PE64 probe of pure-Rust console & host executables
$consoleExe = Join-Path $repoRoot 'native\bin\x64\deskpilot-console.exe'
$rConsole = Inspect-NativeExeArtifact $consoleExe (300 * 1024) 'DeskPilot' @('DeskPilot.exe', 'deskpilot-console.exe')
if ($rConsole -ne $null) { $results.Add($rConsole) }

$hostExe = Join-Path $repoRoot 'native\bin\x64\deskpilot-host.exe'
$rHost = Inspect-NativeExeArtifact $hostExe (300 * 1024) 'DeskPilot' @('deskpilot-host.exe')
if ($rHost -ne $null) { $results.Add($rHost) }

# 2. Headless probe of DeskPilot-Setup.exe (pure-Rust DP_RUST_SETUP_V1, min 2 MiB)
$setupExe = Join-Path $repoRoot 'DeskPilot-Setup.exe'
$rSetup = Inspect-InstallerArtifact $setupExe (2 * 1024 * 1024) $false
if ($rSetup -ne $null) { $results.Add($rSetup) }

# 3. Headless probe of DeskPilot-Setup-WP.exe (pure-Rust DP_RUST_SETUP_V1 + Scene assets, min 10 MiB)
$setupWpExe = Join-Path $repoRoot 'DeskPilot-Setup-WP.exe'
if ((Test-Path -LiteralPath $setupWpExe) -or !$IncludeWpOptional) {
    $rWp = Inspect-InstallerArtifact $setupWpExe (10 * 1024 * 1024) $true
    if ($rWp -ne $null) { $results.Add($rWp) }
}

if ($errors.Count -gt 0) {
    Write-Host ("FAIL  Release package probe failed ({0} issue(s)):" -f $errors.Count) -ForegroundColor Red
    foreach ($e in $errors) { Write-Host ("  - {0}" -f $e) -ForegroundColor Red }
    exit 1
}

Write-Host ("PASS  Headless package probe: {0} artifact(s) verified (zero UI launched, zero user data touched)" -f $results.Count) -ForegroundColor Green
foreach ($r in $results) {
    Write-Host ("  - {0,-24} {1,7:N2} MB  SHA256={2}" -f $r.File, $r.SizeMB, $r.SHA256.Substring(0, 16))
}
