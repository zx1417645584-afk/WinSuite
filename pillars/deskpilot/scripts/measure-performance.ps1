param([int]$Seconds = 10)
$processes = @(Get-Process -Name DeskPilot,deskpilot-host,deskpilot-wallpaper -ErrorAction SilentlyContinue)
$start = @{}
foreach ($p in $processes) { $start[$p.Id] = $p.CPU }
$clock = [Diagnostics.Stopwatch]::StartNew()
Start-Sleep -Seconds $Seconds
foreach ($p in $processes) {
    $p.Refresh()
    if (!$p.HasExited) {
        [pscustomobject]@{
            Process = $p.Name
            Id = $p.Id
            CPUPercent = [Math]::Round(($p.CPU-$start[$p.Id])*100/$clock.Elapsed.TotalSeconds/[Environment]::ProcessorCount,2)
            WorkingMiB = [Math]::Round($p.WorkingSet64/1MB,1)
            PrivateMiB = [Math]::Round($p.PrivateMemorySize64/1MB,1)
            Threads = $p.Threads.Count
        }
    }
    $p.Dispose()
}
