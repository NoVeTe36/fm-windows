# Measures fm on this computer, in a folder of its own with made-up files, which it deletes at the end.
# Presses no keys. Leave mouse and keyboard alone while it runs, and keep the screen unlocked.
param(
    # The program as people get it, the one built with `--features bench`, and fm-bench.
    [Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$BenchExe, [Parameter(Mandatory)][string]$FmBench,
    # Where the results go.
    [Parameter(Mandatory)][string]$Out,
    [Parameter(Mandatory)][int]$RefreshHz,
    [int]$Files = 100000, [int]$Copied = 10000, [int]$Runs = 10, [int]$IdleSeconds = 60
)
$ErrorActionPreference = 'Stop'
Add-Type -Namespace Fm -Name Api -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
'@
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$work = Join-Path ([IO.Path]::GetTempPath()) "fm-measure-$PID"
New-Item -ItemType Directory $work | Out-Null

function Invoke-Bench([string]$Name, [string[]]$Arguments) {
    Write-Host "== $Name"
    & $FmBench @Arguments | Tee-Object (Join-Path $Out "$Name.txt")
    # 1 says that a limit was missed, which is a result too.
    if ($LASTEXITCODE -notin 0, 1) { throw "fm-bench $Name ended with $LASTEXITCODE" }
}
function Invoke-Window([string[]]$Arguments) {
    $run = Start-Process $BenchExe -PassThru -ArgumentList $Arguments
    if (-not $run.WaitForExit(180000)) { $run.Kill(); throw 'the measured window did not end' }
}
# Processor time from the cycles that Windows counts. The ticks that `fm-bench watch` reads are too
# coarse for a window that rests.
function Measure-Cycles($App, [int]$Seconds) {
    $before = [uint64]0; $after = [uint64]0
    $clock = [Diagnostics.Stopwatch]::StartNew()
    [void][Fm.Api]::QueryProcessCycleTime($App.Handle, [ref]$before)
    Start-Sleep $Seconds
    [void][Fm.Api]::QueryProcessCycleTime($App.Handle, [ref]$after)
    $mhz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed
    [math]::Round(($after - $before) / ($clock.Elapsed.TotalSeconds * $mhz * 1e6) * 100, 3)
}

try {
    & $FmBench tree "$work/many" --count $Files --seed 1
    foreach ($ix in 1..100) { & $FmBench tree "$work/wide/$ix" --count ($Files / 100) --seed $ix }

    Invoke-Bench 'list' @('list', "$work/many", '--runs', $Runs, '--out', "$Out/list.json")
    Invoke-Bench 'find' @('find', "$work/wide", '--name', 'a', '--runs', $Runs, '--out', "$Out/find.json")
    Invoke-Bench 'copy' @('copy', '--files', $Copied, '--size', 4096, '--out', "$Out/copy.json")

    foreach ($run in 1..3) {
        Write-Host "== window, run $run"
        Invoke-Window @("`"$work\many`"", '--trace', "`"$Out\trace-$run.csv`"", '--autoscroll', '10', '--frames', "`"$work\frames.csv`"")
        Get-Content "$Out/trace-$run.csv"
        Invoke-Bench "frames-$run" @('frames', "$work/frames.csv", '--refresh-hz', $RefreshHz)
    }

    $app = Start-Process $Exe -ArgumentList "`"$work\many`"" -PassThru
    try {
        Start-Sleep 15
        Invoke-Bench 'idle' @('watch', '--pid', $app.Id, '--seconds', $IdleSeconds, '--out', "$Out/idle.json")
        "$(Measure-Cycles $app $IdleSeconds) % of one core while idle, from cycles" | Tee-Object "$Out/idle-cycles.txt"
    }
    finally {
        if (-not $app.HasExited) { [void]$app.CloseMainWindow() }
        if (-not $app.WaitForExit(10000)) { $app.Kill() }
    }
}
finally {
    Remove-Item -Recurse -Force $work
}
