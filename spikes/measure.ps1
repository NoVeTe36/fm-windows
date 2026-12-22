# Measures the list programs on a real PC and writes the numbers to $Out, without names of the
# PC or its user. Reads the security settings and changes none.
# Leave the PC alone while it runs: about 10 minutes for each program.
param(
    [string[]]$Spikes = @('gpui-list', 'winui-list'),
    [string]$Out = "$PSScriptRoot/../docs/decisions/0001-data",
    [int]$Runs = 10,
    [int]$ScrollSeconds = 20,
    [int]$IdleSeconds = 30
)
$ErrorActionPreference = 'Stop'
$bench = (Resolve-Path "$PSScriptRoot/../target/release/fm-bench.exe").Path
$exes = [ordered]@{}
foreach ($spike in $Spikes) { $exes[$spike] = (Resolve-Path "$PSScriptRoot/$spike/target/release/$spike.exe").Path }
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$scratch = Join-Path ([IO.Path]::GetTempPath()) "fm-measure-$PID"
New-Item -ItemType Directory $scratch | Out-Null

# A PC can have more than one graphics card; the one that drives a screen has a refresh rate.
# Windows reports 0 or 1 for "the default of the hardware", which would let any frame pass.
$cards = Get-CimInstance Win32_VideoController
$hz = ($cards | Where-Object CurrentRefreshRate -gt 1 | Measure-Object CurrentRefreshRate -Maximum).Maximum
if (-not $hz) { $hz = 60; Write-Warning 'refresh rate unknown, using 60 Hz' }
$defender = Get-MpComputerStatus -ErrorAction SilentlyContinue
$windows = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$sizes = [ordered]@{}
foreach ($spike in $exes.Keys) { $sizes[$spike] = (Get-Item $exes[$spike]).Length }
[ordered]@{
    cpu                 = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim()
    memory_gb           = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)
    graphics            = @($cards | ForEach-Object Name)
    refresh_hz          = $hz
    windows_build       = "$($windows.CurrentBuild).$($windows.UBR)"
    smart_app_control   = "$($defender.SmartAppControlState)"
    real_time_defender  = "$($defender.RealTimeProtectionEnabled)"
    commit              = (git -C $PSScriptRoot rev-parse HEAD)
    exe_bytes           = $sizes
} | ConvertTo-Json | Out-File "$Out/machine.json" -Encoding utf8

$scanner = "$env:ProgramFiles\Windows Defender\MpCmdRun.exe"
foreach ($spike in $exes.Keys) {
    if (Test-Path $scanner) {
        & $scanner -Scan -ScanType 3 -File $exes[$spike] -DisableRemediation | Out-File "$scratch/scan.txt"
        "exit code $LASTEXITCODE (0 = nothing found)" | Out-File "$Out/$spike-defender.txt" -Encoding utf8
    }
}

# Keeps the screen on while this script runs, as a video player does. No setting is changed.
Add-Type -Namespace Fm -Name Power -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);'
$continuous, $systemRequired, $displayRequired = 0x80000000L, 1, 2
$null = [Fm.Power]::SetThreadExecutionState([uint32]($continuous -bor $systemRequired -bor $displayRequired))

# A locked screen draws nothing of ours, so its numbers would be worthless.
function Assert-Unlocked { if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw 'the screen is locked' } }

if ("$($defender.SmartAppControlState)" -in 'On', 'Eval', 'Evaluation') {
    Write-Warning 'Smart App Control is on. It may block these programs, as nobody has signed them. Leave it on: a block is a result, and is written down as one.'
}
function Start-Spike($spike, $arguments) {
    $options = @{ FilePath = $exes[$spike]; PassThru = $true; NoNewWindow = $true }
    if ($arguments) { $options.ArgumentList = $arguments }
    try { $app = Start-Process @options }
    catch {
        $reason = "Windows did not start ${spike}: $($_.Exception.Message) Smart App Control: $($defender.SmartAppControlState). Change no security setting for this."
        $reason | Out-File "$Out/$spike-blocked.txt" -Encoding utf8
        throw $reason
    }
    $null = $app.Handle # without this Windows PowerShell forgets the exit code
    $app
}

try {
    foreach ($run in 1..$Runs) {
        # Alternate, so that a PC that warms up does not favour one program.
        foreach ($spike in $exes.Keys) {
            Assert-Unlocked
            $frames = "$scratch/$spike-$run.csv"
            $app = Start-Spike $spike @('--autoscroll', $ScrollSeconds, '--frames', "`"$frames`"")
            if (-not $app.WaitForExit(1000 * ($ScrollSeconds + 60))) { $app.Kill(); throw "$spike did not finish scrolling" }
            if ($app.ExitCode -ne 0) { throw "$spike run ${run}: stopped with exit code $($app.ExitCode)" }
            $line = & $bench frames $frames --refresh-hz $hz
            if ($LASTEXITCODE -notin 0, 1) { throw "$spike run ${run}: no usable frame log" }
            "run ${run}: $line" | Out-File "$Out/$spike-frames.txt" -Encoding utf8 -Append:($run -gt 1)

            $app = Start-Spike $spike
            try {
                Start-Sleep 5
                & $bench watch --pid $app.Id --seconds $IdleSeconds --out "$Out/$spike-idle-$run.json" | Out-Null
                if ($LASTEXITCODE -eq 2) { throw "cannot measure $spike" }
            }
            finally { if (-not $app.HasExited) { $app.Kill() } }
            Write-Host "$spike run $run of ${Runs}: $line"
        }
    }
    Assert-Unlocked
}
finally {
    $null = [Fm.Power]::SetThreadExecutionState([uint32]$continuous)
    Remove-Item -Recurse $scratch
}
exit 0
