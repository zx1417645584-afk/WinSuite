<#
.SYNOPSIS
    Sync official upstream sources for the Four Pillars (Argus, Rustyfiles, DeskPilot)
    into D:\WinRust-custom\pillars\ via clean `git archive HEAD` snapshots (zero nested .git)
    and update pillars\UPSTREAM_SYNC.json.

.PARAMETER Pillars
    Optional subset of pillars to sync: argus, rustyfiles, deskpilot.
    Defaults to third-party upstream pillars (argus, rustyfiles) because deskpilot
    is developed directly as a first-party pillar inside this monorepo.

.PARAMETER DeskPilotLocalPath
    Optional local path to a DeskPilot git repository. When provided and present, archives
    from local HEAD instead of cloning DeskPilot remote.

.PARAMETER NoProxyFallback
    Automatically retry clone with `-c http.proxy= -c https.proxy=` if default git proxy fails.
    Enabled by default ($true).

.EXAMPLE
    .\scripts\sync-pillars-upstream.ps1
    .\scripts\sync-pillars-upstream.ps1 -Pillars argus,rustyfiles
    .\scripts\sync-pillars-upstream.ps1 -DeskPilotLocalPath 'D:\Users\Administrator\Desktop\桌面自动整理项目'
#>
[CmdletBinding()]
param(
    [ValidateSet('argus', 'rustyfiles', 'deskpilot')]
    [string[]]$Pillars = @('argus', 'rustyfiles'),

    [string]$DeskPilotLocalPath = '',

    [bool]$NoProxyFallback = $true
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$PillarsRoot = Join-Path $RepoRoot 'pillars'
$ManifestPath = Join-Path $PillarsRoot 'UPSTREAM_SYNC.json'
$TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("winrust-pillar-sync-" + [Guid]::NewGuid().ToString('N'))

$Sources = @{
    argus = @{
        url     = 'https://github.com/Ray-lea/Argus.git'
        license = 'AGPL-3.0-only'
    }
    rustyfiles = @{
        url     = 'https://github.com/gelenmedya/rustyfiles.git'
        license = 'MIT'
    }
    deskpilot = @{
        url     = 'https://github.com/zx1417645584-afk/DeskPilot.git'
        license = 'MIT OR Apache-2.0'
    }
}

function Invoke-GitCloneShallow {
    param([string]$Url, [string]$Dest)
    Write-Host "[sync] Shallow-cloning $Url ..."
    & git clone --depth 1 $Url $Dest
    if ($LASTEXITCODE -ne 0 -and $NoProxyFallback) {
        if (Test-Path $Dest) { Remove-Item -Recurse -Force $Dest }
        Write-Warning "[sync] Default proxy clone failed for $Url; retrying without proxy..."
        & git -c http.proxy= -c https.proxy= clone --depth 1 $Url $Dest
    }
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to clone $Url"
    }
}

function Export-CleanArchive {
    param([string]$SourceRepo, [string]$TargetDir, [string]$TempTar)
    if (Test-Path $TargetDir) { Remove-Item -Recurse -Force $TargetDir }
    New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
    if (Test-Path $TempTar) { Remove-Item -Force $TempTar }

    & git -C $SourceRepo archive --format=tar -o $TempTar HEAD
    if ($LASTEXITCODE -ne 0) { throw "git archive failed for $SourceRepo" }

    & tar -xf $TempTar -C $TargetDir
    if ($LASTEXITCODE -ne 0) { throw "tar extract failed for $TargetDir" }

    Remove-Item -Force $TempTar
}

New-Item -ItemType Directory -Force -Path $TempRoot | Out-Null
New-Item -ItemType Directory -Force -Path $PillarsRoot | Out-Null

try {
    # Load existing manifest if present so untouched pillars preserve their metadata
    $manifest = [ordered]@{}
    if (Test-Path $ManifestPath) {
        $existing = Get-Content -Raw -Encoding UTF8 $ManifestPath | ConvertFrom-Json
        if ($existing.pillars) {
            foreach ($prop in $existing.pillars.PSObject.Properties) {
                $entry = [ordered]@{}
                foreach ($field in $prop.Value.PSObject.Properties) {
                    $entry[$field.Name] = $field.Value
                }
                $manifest[$prop.Name] = $entry
            }
        }
    }

    $nowUtc = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')

    # Preserve existing winrust upstream base metadata if present; initialize only when missing
    if (-not $manifest.Contains('winrust')) {
        $winrustBranch = (& git -C $RepoRoot rev-parse --abbrev-ref HEAD).Trim()
        $winrustSha = (& git -C $RepoRoot rev-parse HEAD).Trim()
        $manifest['winrust'] = [ordered]@{
            upstream_url  = 'https://github.com/HuhDept/WinRust.git'
            custom_origin = 'https://github.com/zx1417645584-afk/WinRust-custom.git'
            branch        = $winrustBranch
            commit_sha    = $winrustSha
            license       = 'MIT OR Apache-2.0'
            synced_at_utc = $nowUtc
        }
    }

    foreach ($name in $Pillars) {
        $cfg = $Sources[$name]
        $sourceRepo = Join-Path $TempRoot $name

        if ($name -eq 'deskpilot' -and $DeskPilotLocalPath -and (Test-Path (Join-Path $DeskPilotLocalPath '.git'))) {
            Write-Host "[sync] Using local DeskPilot repository: $DeskPilotLocalPath"
            $sourceRepo = $DeskPilotLocalPath
        } else {
            Invoke-GitCloneShallow -Url $cfg.url -Dest $sourceRepo
        }

        $branch = (& git -C $sourceRepo rev-parse --abbrev-ref HEAD).Trim()
        $sha = (& git -C $sourceRepo rev-parse HEAD).Trim()
        $targetDir = Join-Path $PillarsRoot $name
        $tempTar = Join-Path $TempRoot "$name.tar"

        Export-CleanArchive -SourceRepo $sourceRepo -TargetDir $targetDir -TempTar $tempTar

        # Sanity check: ensure no nested .git directory leaked
        $nested = Get-ChildItem -Path $targetDir -Recurse -Force -Filter '.git' -ErrorAction SilentlyContinue
        if ($nested) {
            throw "Nested .git found under $targetDir : $($nested.FullName -join ', ')"
        }

        $manifest[$name] = [ordered]@{
            upstream_url  = $cfg.url
            branch        = $branch
            commit_sha    = $sha
            license       = $cfg.license
            synced_at_utc = $nowUtc
        }
        Write-Host "[sync] Synced $name ($branch @ $sha) -> $targetDir"
    }

    $outputObj = [ordered]@{
        schema_version = 1
        updated_at_utc = $nowUtc
        pillars        = $manifest
    }

    $json = $outputObj | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText($ManifestPath, $json + "`n", [System.Text.UTF8Encoding]::new($false))
    Write-Host "[sync] Updated $ManifestPath"

    # Verify root Cargo workspace still parses cleanly
    Write-Host "[sync] Verifying Cargo workspace metadata..."
    & cargo metadata --no-deps --format-version 1 --manifest-path (Join-Path $RepoRoot 'Cargo.toml') | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "cargo metadata failed after pillar sync!"
    }
    Write-Host "[sync] Done! Cargo workspace is healthy."
} finally {
    if (Test-Path $TempRoot) {
        Remove-Item -Recurse -Force $TempRoot -ErrorAction SilentlyContinue
    }
}
