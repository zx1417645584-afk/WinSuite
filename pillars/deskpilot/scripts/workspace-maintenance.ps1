param([switch]$Apply)
$ErrorActionPreference = 'Stop'
$repoRoot = [IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot)).TrimEnd('\')
$reportDir = Join-Path $repoRoot '.maintenance'

function Assert-SafeContainedPath([string]$targetPath) {
    $full = [IO.Path]::GetFullPath($targetPath)
    if (!$full.StartsWith($repoRoot + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "Path escape rejected: $full"
    }
    $cur = $full
    while ($cur.Length -gt $repoRoot.Length) {
        if (Test-Path -LiteralPath $cur) {
            $attr = (Get-Item -LiteralPath $cur -Force).Attributes
            if (($attr -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Symlink/junction rejected in path chain: $cur"
            }
        }
        $parent = Split-Path -Parent $cur
        if ($parent -eq $cur) { break }
        $cur = $parent
    }
}

# Managed transient cleanup targets inside workspace (NEVER touches src/, data/, assets/, wallpapers/, DeskPilotRuntime/)
$candidates = New-Object System.Collections.Generic.List[object]

function Add-Candidate([string]$path, [string]$kind, [string]$reason) {
    if (!(Test-Path -LiteralPath $path)) { return }
    Assert-SafeContainedPath $path
    $bytes = 0L
    $item = Get-Item -LiteralPath $path -Force
    if ($item.PSIsContainer) {
        Get-ChildItem -LiteralPath $path -Recurse -File -Force -ErrorAction SilentlyContinue | ForEach-Object { $bytes += $_.Length }
    } else {
        $bytes = $item.Length
    }
    $candidates.Add([PSCustomObject]@{
        Path = $path.Substring($repoRoot.Length + 1)
        FullPath = $path
        Kind = $kind
        IsDir = $item.PSIsContainer
        Bytes = $bytes
        Reason = $reason
    })
}

# 1. Leftover installer temp zip files
Get-ChildItem -LiteralPath (Join-Path $repoRoot 'installer') -Filter 'wp-*.zip' -File -ErrorAction SilentlyContinue | ForEach-Object {
    Add-Candidate $_.FullName 'installer-temp-zip' 'Interrupted installer runtime staging archive'
}
Add-Candidate (Join-Path $repoRoot 'installer\wallpapers.zip') 'installer-temp-zip' 'Leftover installer wallpaper staging archive'

# 2. Test-generated transient screenshots & compiled test binary (rebuilt by build.ps1 -Test)
Get-ChildItem -LiteralPath (Join-Path $repoRoot 'tests') -Filter '*.png' -File -ErrorAction SilentlyContinue | ForEach-Object {
    Add-Candidate $_.FullName 'test-screenshot' 'Generated visual test snapshot'
}

# 3. Empty recordings directory files older than 7 days (none deleted unless older than 7d)
$recDir = Join-Path $repoRoot 'recordings'
if (Test-Path -LiteralPath $recDir) {
    $cutoff = (Get-Date).AddDays(-7)
    Get-ChildItem -LiteralPath $recDir -File -ErrorAction SilentlyContinue | Where-Object { $_.LastWriteTime -lt $cutoff } | ForEach-Object {
        Add-Candidate $_.FullName 'old-recording' 'Recording older than 7 days'
    }
}

$totalBytes = ($candidates | Measure-Object -Property Bytes -Sum).Sum
if ($null -eq $totalBytes) { $totalBytes = 0 }

$deleted = New-Object System.Collections.Generic.List[string]
if ($Apply -and $candidates.Count -gt 0) {
    foreach ($c in $candidates) {
        Assert-SafeContainedPath $c.FullPath
        if ($c.IsDir) { Remove-Item -LiteralPath $c.FullPath -Recurse -Force }
        else { Remove-Item -LiteralPath $c.FullPath -Force }
        $deleted.Add($c.Path)
    }
}

$report = [ordered]@{
    timestamp = (Get-Date).ToString('o')
    mode = if ($Apply) { 'apply' } else { 'inspect' }
    workspace = $repoRoot
    candidateCount = $candidates.Count
    reclaimBytes = $totalBytes
    candidates = @($candidates | ForEach-Object { [ordered]@{ path = $_.Path; kind = $_.Kind; bytes = $_.Bytes; reason = $_.Reason } })
    deleted = @($deleted)
}

if (!(Test-Path -LiteralPath $reportDir)) { New-Item -ItemType Directory -Path $reportDir | Out-Null }
$reportName = if ($Apply) { 'last-cleanup.json' } else { 'last-inspection.json' }
$reportFile = Join-Path $reportDir $reportName
$report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $reportFile -Encoding UTF8

if ($Apply) {
    Write-Host ("PASS  Workspace maintenance applied: removed {0} item(s), freed {1:N1} KB (report: .maintenance\last-cleanup.json)" -f $deleted.Count, ($totalBytes / 1KB)) -ForegroundColor Green
} else {
    Write-Host ("PASS  Workspace inspection (dry-run): {0} candidate(s), {1:N1} KB reclaimable (report: .maintenance\last-inspection.json)" -f $candidates.Count, ($totalBytes / 1KB)) -ForegroundColor Cyan
    foreach ($c in $candidates) {
        Write-Host ("  - {0} ({1:N1} KB) — {2}" -f $c.Path, ($c.Bytes / 1KB), $c.Reason)
    }
}
