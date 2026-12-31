param(
    [string]$WinRustRepo = 'D:\WinRust-custom',
    [switch]$SkipDeskPilotTests,
    [switch]$RunRustTests
)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$failures = New-Object System.Collections.Generic.List[string]
$warnings = New-Object System.Collections.Generic.List[string]

Write-Host '=== DeskPilot x WinRust Read-Only Ecosystem Audit ===' -ForegroundColor Cyan

# 1. DeskPilot static gates (+ optional isolated regression tests)
Write-Host '[1/5] DeskPilot static gates...' -ForegroundColor DarkCyan
$global:LASTEXITCODE = 0
& (Join-Path $PSScriptRoot 'audit-skills.ps1')
if ($global:LASTEXITCODE -and $global:LASTEXITCODE -ne 0) { $failures.Add('DeskPilot audit-skills.ps1 failed') }

$global:LASTEXITCODE = 0
& (Join-Path $PSScriptRoot 'audit-boundaries.ps1')
if ($global:LASTEXITCODE -and $global:LASTEXITCODE -ne 0) { $failures.Add('DeskPilot audit-boundaries.ps1 failed') }

if (-not $SkipDeskPilotTests) {
    Write-Host '[1b/5] DeskPilot isolated tests (SkipNative)...' -ForegroundColor DarkCyan
    $global:LASTEXITCODE = 0
    & (Join-Path $repoRoot 'build.ps1') -Test -SkipNative
    if ($global:LASTEXITCODE -and $global:LASTEXITCODE -ne 0) { $failures.Add('DeskPilot build.ps1 -Test -SkipNative failed') }
}

# 2. WinRust patch-stack branch integrity
Write-Host "[2/5] WinRust patch-stack integrity ($WinRustRepo)..." -ForegroundColor DarkCyan
if (-not (Test-Path -LiteralPath (Join-Path $WinRustRepo '.git'))) {
    $warnings.Add("WinRust repository not found at $WinRustRepo (skipping Rust repo checks)")
} else {
    $hasUpstream = (git -C $WinRustRepo rev-parse --verify upstream-base 2>$null)
    $hasStack = (git -C $WinRustRepo rev-parse --verify custom-stack 2>$null)
    if (-not $hasUpstream -or -not $hasStack) {
        $warnings.Add('WinRust missing upstream-base or custom-stack branch')
    } else {
        $stackCommits = @(git -C $WinRustRepo log --oneline upstream-base..custom-stack 2>$null)
        Write-Host ("PASS  WinRust custom-stack: {0} linear patch(es) above upstream-base" -f $stackCommits.Count) -ForegroundColor Green
        foreach ($line in $stackCommits) { Write-Host ("      - {0}" -f $line) -ForegroundColor DarkGray }

        $treeDiff = @(git -C $WinRustRepo diff --stat main custom-stack 2>$null)
        if ($treeDiff.Count -gt 0) {
            $warnings.Add("WinRust main vs custom-stack tree drift detected ($($treeDiff.Count) lines)")
        } else {
            Write-Host 'PASS  WinRust main <-> custom-stack tree: 0-byte drift' -ForegroundColor Green
        }
    }

    $dirty = @(git -C $WinRustRepo status --porcelain 2>$null | Where-Object { $_ -notmatch '^\?\?\s+dist/' })
    if ($dirty.Count -gt 0) {
        $warnings.Add("WinRust has $($dirty.Count) uncommitted change(s) outside dist/")
    }

    # 3. Cross-repo contract anchors
    Write-Host '[3/5] Cross-repo contract anchors (DeskPilot <-> WinRust)...' -ForegroundColor DarkCyan
    $rustSrcRoots = @(
        (Join-Path $WinRustRepo 'common\src'),
        (Join-Path $WinRustRepo 'plugins\topbar\src'),
        (Join-Path $WinRustRepo 'plugins\rust-explorer\src')
    ) | Where-Object { Test-Path -LiteralPath $_ }
    $rustFiles = @(Get-ChildItem -Path $rustSrcRoots -Recurse -Filter '*.rs' -File -ErrorAction SilentlyContinue)
    $anchors = @(
        @{ Name = 'topbar tray flyout class'; Pattern = 'topbar_trayfly' },
        @{ Name = 'WinRustStyleChanged broadcast msg'; Pattern = 'WinRustStyleChanged' },
        @{ Name = 'shared autohide.txt file'; Pattern = 'autohide\.txt' },
        @{ Name = 'shared align-left.txt file'; Pattern = 'align-left\.txt' },
        @{ Name = 'shared bar-opacity.txt file'; Pattern = 'bar-opacity\.txt' },
        @{ Name = 'rust-explorer --bin recycle flag'; Pattern = '--bin' }
    )
    $missingAnchors = 0
    foreach ($a in $anchors) {
        $hit = $rustFiles | Select-String -Pattern $a.Pattern | Select-Object -First 1
        if (-not $hit) {
            $failures.Add("Missing WinRust contract anchor [$($a.Name)] (pattern: $($a.Pattern))")
            $missingAnchors++
        }
    }
    if ($missingAnchors -eq 0) {
        Write-Host ("PASS  All {0}/{0} DeskPilot <-> WinRust contract anchors verified" -f $anchors.Count) -ForegroundColor Green
    }

    # 4. Deployed Rust binaries SHA256 sync check
    Write-Host '[4/5] Deployed WinRust binary SHA256 sync check...' -ForegroundColor DarkCyan
    $pf = $env:ProgramFiles
    $pairs = @(
        @{ Name = 'topbar.exe';        Built = 'target\release\topbar.exe';        Installed = (Join-Path $pf 'topbar\topbar.exe') },
        @{ Name = 'oxid-settings.exe'; Built = 'target\release\oxid-settings.exe'; Installed = (Join-Path $pf 'topbar\oxid-settings.exe') },
        @{ Name = 'reshell.exe';       Built = 'target\release\reshell.exe';       Installed = (Join-Path $pf 'topbar\reshell.exe') },
        @{ Name = 'rust-explorer.exe'; Built = 'target\release\rust-explorer.exe'; Installed = (Join-Path $pf 'rust-explorer\rust-explorer.exe') },
        @{ Name = 'rs-shell.exe';      Built = 'target\release\rs-shell.exe';      Installed = (Join-Path $pf 'rust-explorer\rs-shell.exe') },
        @{ Name = 'rust-settings.exe'; Built = 'target\release\rust-settings.exe'; Installed = (Join-Path $pf 'rust-settings\rust-settings.exe') },
        @{ Name = 'rs-wallpaper.exe';  Built = 'target\release\rs-wallpaper.exe';  Installed = (Join-Path $pf 'rust-settings\rs-wallpaper.exe') }
    )
    $synced = 0; $stale = 0; $absent = 0
    foreach ($p in $pairs) {
        $builtPath = Join-Path $WinRustRepo $p.Built
        if (-not (Test-Path -LiteralPath $p.Installed)) {
            $absent++
            Write-Host ("  SKIP  {0,-18} not installed at {1}" -f $p.Name, $p.Installed) -ForegroundColor DarkGray
            continue
        }
        if (-not (Test-Path -LiteralPath $builtPath)) {
            $warnings.Add("Built binary missing for $($p.Name): $builtPath")
            continue
        }
        $h1 = (Get-FileHash -LiteralPath $builtPath -Algorithm SHA256).Hash
        $h2 = (Get-FileHash -LiteralPath $p.Installed -Algorithm SHA256).Hash
        if ($h1 -eq $h2) {
            $synced++
            Write-Host ("  SYNC  {0,-18} SHA256={1}" -f $p.Name, $h1.Substring(0, 12)) -ForegroundColor Green
        } else {
            $stale++
            $warnings.Add("Installed $($p.Name) differs from latest target\release build")
            Write-Host ("  STALE {0,-18} built={1} installed={2}" -f $p.Name, $h1.Substring(0, 12), $h2.Substring(0, 12)) -ForegroundColor Yellow
        }
    }
    Write-Host ("INFO  Binary sync summary: {0} synced, {1} stale, {2} not installed" -f $synced, $stale, $absent) -ForegroundColor DarkCyan

    if ($RunRustTests) {
        $cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
        if (-not (Test-Path -LiteralPath $cargo)) {
            $cmd = Get-Command cargo -ErrorAction SilentlyContinue
            if ($cmd) { $cargo = $cmd.Source }
        }
        if ($cargo -and (Test-Path -LiteralPath $cargo)) {
            Write-Host '[4b/5] Running Rust unit tests for patched crates...' -ForegroundColor DarkCyan
            Push-Location $WinRustRepo
            try {
                & $cargo test -p topbar -p rust-explorer -p rust-settings --quiet
                if ($LASTEXITCODE -ne 0) { $failures.Add('WinRust cargo test failed') }
            } finally {
                Pop-Location
            }
        } else {
            $warnings.Add('cargo.exe not found; skipped -RunRustTests')
        }
    }
}

# 5. Live ecosystem process memory snapshot (read-only)
Write-Host '[5/5] Live ecosystem memory snapshot (read-only)...' -ForegroundColor DarkCyan
$procs = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -match '^(DeskPilot|topbar|rust-explorer|rust-settings|ClipboardX)$' } | Sort-Object ProcessName)
if ($procs.Count -eq 0) {
    Write-Host '  (no ecosystem processes currently running)' -ForegroundColor DarkGray
} else {
    $totalPm = 0.0
    foreach ($pr in $procs) {
        $ws = [math]::Round($pr.WorkingSet64 / 1MB, 1)
        $pm = [math]::Round($pr.PrivateMemorySize64 / 1MB, 1)
        $totalPm += $pm
        Write-Host ("  LIVE  {0,-16} PID={1,-6} WS={2,6:N1} MB  Private={3,6:N1} MB" -f $pr.ProcessName, $pr.Id, $ws, $pm) -ForegroundColor Gray
    }
    Write-Host ("INFO  Combined ecosystem Private Memory: {0:N1} MB across {1} process(es)" -f $totalPm, $procs.Count) -ForegroundColor DarkCyan
}

if ($warnings.Count -gt 0) {
    Write-Host ("WARN  {0} advisory warning(s):" -f $warnings.Count) -ForegroundColor Yellow
    foreach ($w in $warnings) { Write-Host ("  - {0}" -f $w) -ForegroundColor Yellow }
}
if ($failures.Count -gt 0) {
    Write-Host ("FAIL  Ecosystem audit failed ({0} failure(s)):" -f $failures.Count) -ForegroundColor Red
    foreach ($f in $failures) { Write-Host ("  - {0}" -f $f) -ForegroundColor Red }
    exit 1
}

Write-Host '=== ECOSYSTEM AUDIT PASSED ===' -ForegroundColor Green
exit 0
