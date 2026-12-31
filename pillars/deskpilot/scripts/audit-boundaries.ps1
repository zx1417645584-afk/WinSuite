$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$errors = New-Object System.Collections.Generic.List[string]
$warnings = New-Object System.Collections.Generic.List[string]

# 1. Verify .NET 8 SDK projects & pure-Rust native workspace crates are intact
$csprojPath = Join-Path $repoRoot 'DeskPilot.csproj'
$testCsprojPath = Join-Path $repoRoot 'tests\DeskPilot.Tests.csproj'
$topSrcFiles = Get-ChildItem -LiteralPath (Join-Path $repoRoot 'src') -Filter '*.cs' -File
if (!(Test-Path -LiteralPath $csprojPath)) {
    $errors.Add('Missing DeskPilot.csproj')
} else {
    $csprojText = [IO.File]::ReadAllText($csprojPath, [Text.Encoding]::UTF8)
    if ($csprojText -notmatch 'Compile Include="src\\\*\*\\\*\.cs"') {
        $errors.Add('DeskPilot.csproj missing recursive src\**\*.cs compile include')
    }
}
if (!(Test-Path -LiteralPath $testCsprojPath)) {
    $errors.Add('Missing tests\DeskPilot.Tests.csproj')
}
foreach ($rustSrc in @(
    'rust\deskpilot-core\src\lib.rs',
    'rust\deskpilot-glass\src\lib.rs',
    'rust\deskpilot-scan\src\lib.rs',
    'rust\deskpilot-host\src\main.rs',
    'rust\deskpilot-setup\src\main.rs',
    'rust\deskpilot-wallpaper\src\main.rs',
    'rust\deskpilot-console\src\main.rs'
)) {
    if (!(Test-Path -LiteralPath (Join-Path $repoRoot $rustSrc))) {
        $errors.Add("Missing pure-Rust native source: $rustSrc")
    }
}

# 2. Architectural layer boundary matrix (C# symbol reference checks)
function Strip-CommentsAndStrings([string]$code) {
    $clean = [regex]::Replace($code, '//[^\r\n]*', '')
    $clean = [regex]::Replace($clean, '/\*[\s\S]*?\*/', '')
    $clean = [regex]::Replace($clean, '"(?:\\.|[^"\\])*"', '""')
    return $clean
}

$rules = @(
    @{
        Name = 'Core layer must not reference UI windows or business engines'
        Files = @(Get-ChildItem -LiteralPath (Join-Path $repoRoot 'src\Core') -Filter '*.cs' -Recurse -File)
        Forbidden = @('MainWindow', 'DockBarWindow', 'ZoneFrameWindow', 'TopSystemBarWindow', 'DesktopEngine', 'WorkshopService', 'UninstallerEngine')
    },
    @{
        Name = 'Models.cs must not reference UI windows or service controllers'
        Files = @(Get-Item -LiteralPath (Join-Path $repoRoot 'src\Models.cs'))
        Forbidden = @('MainWindow', 'DockBarWindow', 'ZoneFrameWindow', 'TopSystemBarWindow', 'DesktopEngine', 'WorkshopService', 'WallpaperEngineController')
    },
    @{
        Name = 'Wallpaper backend services must not directly depend on MainWindow UI controls (except WallpaperImports partial)'
        Files = @(Get-ChildItem -LiteralPath (Join-Path $repoRoot 'src\Wallpaper') -Filter '*.cs' -Recurse -File | Where-Object { $_.Name -ne 'WallpaperImports.cs' })
        Forbidden = @('MainWindow', 'DockBarWindow', 'ZoneFrameWindow', 'TopSystemBarWindow')
    },
    @{
        Name = 'Desktop engine partials must not directly depend on UI windows'
        Files = @(Get-ChildItem -LiteralPath (Join-Path $repoRoot 'src\Engine') -Filter '*.cs' -Recurse -File)
        Forbidden = @('MainWindow', 'DockBarWindow', 'ZoneFrameWindow', 'TopSystemBarWindow')
    }
)

foreach ($rule in $rules) {
    foreach ($file in $rule.Files) {
        $raw = [IO.File]::ReadAllText($file.FullName, [Text.Encoding]::UTF8)
        $code = Strip-CommentsAndStrings $raw
        $rel = $file.FullName.Substring($repoRoot.Length + 1)
        foreach ($sym in $rule.Forbidden) {
            if ($code -match ("\b" + [regex]::Escape($sym) + "\b")) {
                $errors.Add("Boundary violation [$($rule.Name)]: $rel references forbidden symbol '$sym'")
            }
        }
    }
}

# 3. Verify docs/module-index.md covers every src/**/*.cs file (zero documentation drift)
$moduleIndexPath = Join-Path $repoRoot 'docs\module-index.md'
if (!(Test-Path -LiteralPath $moduleIndexPath)) {
    $errors.Add('Missing docs/module-index.md')
} else {
    $moduleIndex = [IO.File]::ReadAllText($moduleIndexPath, [Text.Encoding]::UTF8)
    $allSrcForIndex = Get-ChildItem -LiteralPath (Join-Path $repoRoot 'src') -Filter '*.cs' -Recurse -File
    foreach ($sf in $allSrcForIndex) {
        $relSlash = $sf.FullName.Substring($repoRoot.Length + 1).Replace('\', '/')
        if ($moduleIndex.IndexOf($relSlash, [StringComparison]::OrdinalIgnoreCase) -lt 0) {
            $errors.Add("docs/module-index.md missing source entry: $relSlash")
        }
    }
}

# 4. Pure-Rust host static redline checks (Desktop KnownFolder & CJK IME wiring)
$watcherPath = Join-Path $repoRoot 'rust\deskpilot-host\src\watcher.rs'
if (!(Test-Path -LiteralPath $watcherPath)) {
    $errors.Add('Missing rust\deskpilot-host\src\watcher.rs')
} else {
    $watcherRaw = [IO.File]::ReadAllText($watcherPath, [Text.Encoding]::UTF8)
    $watcherCode = [regex]::Replace([regex]::Replace($watcherRaw, '/\*[\s\S]*?\*/', ''), '//[^\r\n]*', '')
    if ($watcherCode -notmatch '\bSHGetKnownFolderPath\b' -or $watcherCode -notmatch '\bFOLDERID_Desktop\b') {
        $errors.Add('Redline violation: rust\deskpilot-host\src\watcher.rs must resolve Desktop via SHGetKnownFolderPath + FOLDERID_Desktop')
    }
    $userProfileMatches = [regex]::Matches($watcherCode, 'USERPROFILE')
    if ($userProfileMatches.Count -gt 0) {
        $hasGuardedFallback = $watcherCode -match 'resolve_known_folder\s*\(\s*&FOLDERID_Desktop\s*\)\s*\.or_else\s*\('
        if ($userProfileMatches.Count -gt 1 -or -not $hasGuardedFallback) {
            $errors.Add('Redline violation: bare USERPROFILE + Desktop hardcoding detected in rust\deskpilot-host\src\watcher.rs (must use SHGetKnownFolderPath)')
        }
    }
}

$imeEditPath = Join-Path $repoRoot 'rust\deskpilot-host\src\ime_edit.rs'
$hostMainPath = Join-Path $repoRoot 'rust\deskpilot-host\src\main.rs'
if (!(Test-Path -LiteralPath $imeEditPath)) {
    $errors.Add('Redline violation: missing shared CJK IME module rust\deskpilot-host\src\ime_edit.rs')
} else {
    $imeRaw = [IO.File]::ReadAllText($imeEditPath, [Text.Encoding]::UTF8)
    if ($imeRaw -notmatch '\bWM_IME_COMPOSITION\b' -or $imeRaw -notmatch '\bImmGetCompositionStringW\b') {
        $errors.Add('Redline violation: rust\deskpilot-host\src\ime_edit.rs missing WM_IME_COMPOSITION / ImmGetCompositionStringW implementation')
    }
}
if (Test-Path -LiteralPath $hostMainPath) {
    $hostMainRaw = [IO.File]::ReadAllText($hostMainPath, [Text.Encoding]::UTF8)
    if ($hostMainRaw -notmatch '(?m)^\s*mod\s+ime_edit\s*;') {
        $errors.Add('Redline violation: rust\deskpilot-host\src\main.rs must declare mod ime_edit;')
    }
}
foreach ($imeTarget in @(
    'rust\deskpilot-host\src\island.rs',
    'rust\deskpilot-host\src\custom_widget.rs'
)) {
    $imeTargetPath = Join-Path $repoRoot $imeTarget
    if (!(Test-Path -LiteralPath $imeTargetPath)) {
        $errors.Add("Missing host input module: $imeTarget")
    } else {
        $targetRaw = [IO.File]::ReadAllText($imeTargetPath, [Text.Encoding]::UTF8)
        if ($targetRaw -notmatch 'WM_IME_COMPOSITION\s*=>') {
            $errors.Add("Redline violation: $imeTarget must handle WM_IME_COMPOSITION for CJK IME input")
        }
    }
}
$hostSrcDir = Join-Path $repoRoot 'rust\deskpilot-host\src'
if (Test-Path -LiteralPath $hostSrcDir) {
    $unwiredImeFiles = New-Object System.Collections.Generic.List[string]
    foreach ($rsFile in (Get-ChildItem -LiteralPath $hostSrcDir -Filter '*.rs' -File)) {
        if ($rsFile.Name -in @('ime_edit.rs', 'island.rs', 'custom_widget.rs')) { continue }
        $rsRaw = [IO.File]::ReadAllText($rsFile.FullName, [Text.Encoding]::UTF8)
        if ($rsRaw -match 'WM_CHAR\s*=>' -and $rsRaw -notmatch 'WM_IME_COMPOSITION\s*=>') {
            $unwiredImeFiles.Add($rsFile.Name)
        }
    }
    if ($unwiredImeFiles.Count -gt 0) {
        $warnings.Add("Host WM_CHAR inputs pending WM_IME_COMPOSITION wiring: $($unwiredImeFiles -join ', ')")
    }
}

# 5. Zero bare empty C# catch {} gate (prevent regression back to silent exception swallowing)
$allCs = Get-ChildItem -LiteralPath (Join-Path $repoRoot 'src') -Filter '*.cs' -Recurse -File
foreach ($f in $allCs) {
    if ($f.Name -eq 'DiagLog.cs') { continue }
    $raw = [IO.File]::ReadAllText($f.FullName, [Text.Encoding]::UTF8)
    $code = Strip-CommentsAndStrings $raw
    $emptyCatchHits = [regex]::Matches($code, '\bcatch\s*(\([^)]*\))?\s*\{\s*\}')
    $badCount = 0
    foreach ($m in $emptyCatchHits) {
        if ($m.Value -match '\(\s*(?:System\.)?OperationCanceledException\b') { continue }
        $badCount++
    }
    if ($badCount -gt 0) {
        $rel = $f.FullName.Substring($repoRoot.Length + 1)
        $errors.Add("Empty catch violation: $rel contains $badCount bare empty catch {} block(s) (route via DiagLog.Swallow)")
    }
}

# 6. Single-file size & modularity advisory report (tracks C# >1,000 lines & self-Rust >2,500 lines)
$oversized = New-Object System.Collections.Generic.List[object]
foreach ($f in $allCs) {
    $lines = (Get-Content -LiteralPath $f.FullName).Count
    if ($lines -gt 1000) {
        $rel = $f.FullName.Substring($repoRoot.Length + 1)
        $oversized.Add([PSCustomObject]@{ File = $rel; Lines = $lines })
    }
}
$oversizedRust = New-Object System.Collections.Generic.List[object]
$rustSelfRoots = @('deskpilot-core', 'deskpilot-glass', 'deskpilot-scan', 'deskpilot-setup', 'deskpilot-wallpaper', 'deskpilot-host', 'deskpilot-console')
foreach ($crate in $rustSelfRoots) {
    $cDir = Join-Path $repoRoot ("rust\" + $crate + "\src")
    if (!(Test-Path -LiteralPath $cDir)) { continue }
    foreach ($rf in (Get-ChildItem -LiteralPath $cDir -Filter '*.rs' -Recurse -File)) {
        $lines = (Get-Content -LiteralPath $rf.FullName).Count
        if ($lines -gt 2500) {
            $rel = $rf.FullName.Substring($repoRoot.Length + 1)
            $oversizedRust.Add([PSCustomObject]@{ File = $rel; Lines = $lines })
        }
    }
}

if ($errors.Count -gt 0) {
    Write-Host ("FAIL  Boundary audit failed ({0} violation(s)):" -f $errors.Count) -ForegroundColor Red
    foreach ($e in $errors) { Write-Host ("  - {0}" -f $e) -ForegroundColor Red }
    exit 1
}

Write-Host ("PASS  Boundary audit: 0 layer/redline violations, DeskPilot.csproj covers all {0} top-level src/*.cs files ({1} C# >1k, {2} self-Rust >2.5k tracked)" -f $topSrcFiles.Count, $oversized.Count, $oversizedRust.Count) -ForegroundColor Green
foreach ($w in $warnings) {
    Write-Host ("WARN  {0}" -f $w) -ForegroundColor Yellow
}
if ($oversized.Count -gt 0) {
    $top3 = ($oversized | Sort-Object Lines -Descending | Select-Object -First 3 | ForEach-Object { "$($_.File)($($_.Lines))" }) -join ', '
    Write-Host ("INFO  Top oversized C# files (refactor via partial class when touching): {0}" -f $top3) -ForegroundColor DarkGray
}
if ($oversizedRust.Count -gt 0) {
    $top3Rs = ($oversizedRust | Sort-Object Lines -Descending | Select-Object -First 3 | ForEach-Object { "$($_.File)($($_.Lines))" }) -join ', '
    Write-Host ("INFO  Top oversized self-Rust files (split into submodules when touching): {0}" -f $top3Rs) -ForegroundColor DarkGray
}
