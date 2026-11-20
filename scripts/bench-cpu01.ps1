# [BENCH-cpu01] CPU-usage sampler for embed_cpu_bench.
# Usage: powershell -File scripts\bench-cpu01.ps1 [extra bench args]
# Samples the bench process's CPU% every 200ms; red = sustained near-100% of
# one core per thread across many cores; green = bounded. Throwaway — delete
# before merge.
param(
    [string]$BenchArgs = "2000 10"
)

$ErrorActionPreference = "Stop"
$exe = Join-Path $PSScriptRoot "..\target\release\examples\embed_cpu_bench.exe"
$env:MEMEX_HOME = Join-Path $env:TEMP "memex-bench"

Write-Host "[sampler] MEMEX_HOME=$env:MEMEX_HOME"
Write-Host "[sampler] starting bench: $exe $BenchArgs"

$proc = Start-Process -FilePath $exe -ArgumentList $BenchArgs -PassThru -NoNewWindow `
    -RedirectStandardError "$env:TEMP\memex-bench\bench-stderr.log"
$samples = @()
$cores = [Environment]::ProcessorCount

while (-not $proc.HasExited) {
    Start-Sleep -Milliseconds 200
    $proc.Refresh()
    if ($proc.HasExited) { break }
    # CPU is seconds across all cores; % of ONE core = CPU*100/(elapsed)
    $cpu = $proc.TotalProcessorTime.TotalSeconds
    $wall = ((Get-Date) - $proc.StartTime).TotalSeconds
    if ($wall -gt 0) {
        $samples += [math]::Round(($cpu / $wall) * 100, 0)  # % of one core
    }
}
$proc.WaitForExit()
Write-Host "[sampler] exit code: $($proc.ExitCode)"
Get-Content "$env:TEMP\memex-bench\bench-stderr.log" | Write-Host

if ($samples.Count -gt 0) {
    $peak = ($samples | Measure-Object -Maximum).Maximum
    $avg = [math]::Round(($samples | Measure-Object -Average).Average, 0)
    $coresUsed = [math]::Round($peak / (100 / $cores), 1)
    Write-Host "[sampler] cores: $cores | peak: $peak% of one core | avg: $avg% | ~peak cores used: $coresUsed"
    Write-Host "[sampler] samples: $($samples -join ', ')"
}
