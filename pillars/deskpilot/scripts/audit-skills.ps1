$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$skillPrefix = 'deskpilot-'
$skillsRoot = Join-Path $repoRoot '.agents\skills'

$repoPathPrefixes = @('src/', 'rust/', 'native/', 'scripts/', 'docs/', 'tests/', 'installer/', '.agents/')
$repoRootFiles = @('AGENTS.md', 'README.md', 'build.ps1', 'build-installer.ps1', 'DeskPilot.csproj')
$ignoredPathPrefixes = @('dist/', 'build/', 'data/', 'DeskPilotRuntime/', 'Wallpaper/', 'native/bin/')

$defaultLimitBytes = 8704
$sizeLimits = @{
    'deskpilot-architecture'     = 6656
    'deskpilot-diagnostics'      = 6656
    'deskpilot-release-workflow' = 6656
    'deskpilot-skill-governance' = 6656
}

$redlineAnchors = @(
    @{ Id = 'dotnet8-rust';  Skill = 'deskpilot-architecture';       Pattern = 'Rust.*\.NET 8|\.NET 8.*Rust';                 Label = 'Rust + .NET 8 混编架构基线' },
    @{ Id = 'release-auth';  Skill = 'deskpilot-release-workflow';   Pattern = '未经明确授权';                               Label = '发版授权底线' },
    @{ Id = 'dpapi-secret';  Skill = 'deskpilot-wallpaper-workshop'; Pattern = 'DPAPI|ProtectedData';                       Label = '凭据 DPAPI 加密底线' },
    @{ Id = 'no-console';    Skill = 'deskpilot-wallpaper-workshop'; Pattern = 'CreateNoWindow\s*=\s*true';                 Label = '无黑框静默下载底线' },
    @{ Id = 'icon-restore';  Skill = 'deskpilot-desktop-zones';      Pattern = 'OriginalIconStates|100%\s*还原';            Label = '系统图标可逆还原底线' },
    @{ Id = 'vsync-drag';    Skill = 'deskpilot-desktop-zones';      Pattern = 'CompositionTarget\.Rendering|DeferWindowPos'; Label = 'VSync 丝滑拖动底线' },
    @{ Id = 'trim-45s';      Skill = 'deskpilot-ui-maintenance';     Pattern = '45\s*秒.*TrimHidden|TrimHidden';            Label = '45 秒托盘休眠回收底线' },
    @{ Id = 'no-leak-log';   Skill = 'deskpilot-diagnostics';        Pattern = '严禁.*密码';                                Label = '排障日志零泄密底线' }
)

$errors = New-Object System.Collections.Generic.List[string]
$summary = New-Object System.Collections.Generic.List[object]
$skillContents = @{}

if (!(Test-Path -LiteralPath $skillsRoot)) {
    Write-Error "Skills directory not found: $skillsRoot"
    exit 1
}

$dirs = Get-ChildItem -LiteralPath $skillsRoot -Directory | Where-Object { $_.Name.StartsWith($skillPrefix, [StringComparison]::OrdinalIgnoreCase) } | Sort-Object Name
if ($dirs.Count -eq 0) {
    Write-Error "No skills found matching prefix '$skillPrefix' in $skillsRoot"
    exit 1
}

foreach ($dir in $dirs) {
    $skillFile = Join-Path $dir.FullName 'SKILL.md'
    if (!(Test-Path -LiteralPath $skillFile)) {
        $errors.Add("$($dir.Name): missing SKILL.md")
        continue
    }
    $fi = Get-Item -LiteralPath $skillFile
    $raw = [IO.File]::ReadAllText($skillFile, [Text.Encoding]::UTF8)
    $skillContents[$dir.Name] = $raw

    # 1. YAML Frontmatter check
    $fmMatch = [regex]::Match($raw, '^---\r?\n([\s\S]*?)\r?\n---')
    if (!$fmMatch.Success) {
        $errors.Add("$($dir.Name): missing or malformed YAML frontmatter")
    } else {
        $body = $fmMatch.Groups[1].Value
        $nameMatch = [regex]::Match($body, '(?m)^name:\s*(.+)$')
        $descMatch = [regex]::Match($body, '(?m)^description:\s*(>-)?\s*([\s\S]*?)(?=^\w+:|\z)')
        $fmName = if ($nameMatch.Success) { $nameMatch.Groups[1].Value.Trim() } else { '' }
        $fmDesc = if ($descMatch.Success) { ($descMatch.Groups[2].Value -replace '\r?\n\s*', ' ').Trim() } else { '' }
        if ($fmName -ne $dir.Name) {
            $errors.Add("$($dir.Name): frontmatter name '$fmName' != directory '$($dir.Name)'")
        }
        if ($fmDesc.Length -lt 25) {
            $errors.Add("$($dir.Name): frontmatter description is too short ($($fmDesc.Length) chars)")
        }
    }

    # 2. Byte budget check
    $limit = if ($sizeLimits.ContainsKey($dir.Name)) { $sizeLimits[$dir.Name] } else { $defaultLimitBytes }
    if ($fi.Length -gt $limit) {
        $errors.Add("$($dir.Name): size $($fi.Length) B exceeds budget $limit B")
    }

    # 3. Dead repo path check
    $tokens = New-Object System.Collections.Generic.HashSet[string]([StringComparer]::OrdinalIgnoreCase)
    foreach ($m in [regex]::Matches($raw, '`([^`\r\n]+)`')) {
        $tok = $m.Groups[1].Value.Trim()
        if ([string]::IsNullOrEmpty($tok)) { continue }
        if ($tok -match '[\s*<>{}]') { continue }
        if ($tok -match '^[a-z][a-z0-9+.-]*://') { continue }
        if ($tok -match '^%.*%\\') { continue }
        $isRootFile = $repoRootFiles -contains $tok
        $hasPrefix = $false
        foreach ($p in $repoPathPrefixes) {
            if ($tok.StartsWith($p, [StringComparison]::OrdinalIgnoreCase)) { $hasPrefix = $true; break }
        }
        if ($isRootFile -or $hasPrefix) { [void]$tokens.Add($tok) }
    }
    foreach ($tok in $tokens) {
        $skip = $false
        foreach ($ign in $ignoredPathPrefixes) {
            if ($tok.StartsWith($ign, [StringComparison]::OrdinalIgnoreCase)) { $skip = $true; break }
        }
        if ($skip) { continue }
        $clean = $tok.TrimEnd('/')
        $fullPath = Join-Path $repoRoot ($clean.Replace('/', '\'))
        if (!(Test-Path -LiteralPath $fullPath)) {
            $errors.Add("$($dir.Name): stale path reference ``$tok``")
        }
    }

    $summary.Add([PSCustomObject]@{ Skill = $dir.Name; Bytes = $fi.Length; Limit = $limit })
}

# 4. Mandatory redline anchor check
foreach ($anchor in $redlineAnchors) {
    $text = $skillContents[$anchor.Skill]
    if ([string]::IsNullOrEmpty($text) -or $text -notmatch $anchor.Pattern) {
        $errors.Add("$($anchor.Skill): missing mandatory redline anchor '$($anchor.Id)' ($($anchor.Label))")
    }
}

if ($errors.Count -gt 0) {
    Write-Host ("FAIL  Skill audit failed ({0} issue(s)):" -f $errors.Count) -ForegroundColor Red
    foreach ($e in $errors) { Write-Host ("  - {0}" -f $e) -ForegroundColor Red }
    exit 1
}

$totalBytes = ($summary | Measure-Object -Property Bytes -Sum).Sum
Write-Host ("PASS  Skill audit: {0} skill(s) verified ({1:N1} KB total, 0 dead paths, 0 budget overflows, {2}/{2} redlines intact)" -f $summary.Count, ($totalBytes / 1KB), $redlineAnchors.Count) -ForegroundColor Green
