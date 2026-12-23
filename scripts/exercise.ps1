# Uses the real window on the CI desktop and prints what a screen reader would find in it.
# CI has no GPU: the times show that measuring works, not how fast the program is.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$BenchExe, [Parameter(Mandatory)][string]$FmBench)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, UIAutomationClient, UIAutomationTypes
$all = [System.Windows.Automation.Condition]::TrueCondition
$root = [System.Windows.Automation.AutomationElement]::RootElement

$work = Join-Path ([IO.Path]::GetTempPath()) "fm-exercise-$PID"
New-Item -ItemType Directory "$work/folder/Ảnh" | Out-Null
'a' | Set-Content "$work/folder/Báo cáo.txt"
'b' | Set-Content "$work/folder/zebra.md"

function Get-Names {
    @($window.FindAll('Descendants', $all) | ForEach-Object {
        "$($_.Current.ControlType.ProgrammaticName -replace 'ControlType.') | $($_.Current.Name)" })
}

function Assert-Name($what, $pattern) {
    foreach ($try in 1..20) {
        $names = Get-Names
        if ($names -match $pattern) { "ok: $what"; return }
        Start-Sleep -Milliseconds 500
    }
    "--- the window holds:"; $names
    throw "missing: $what ($pattern)"
}

function Open-Window($path) {
    $script:app = Start-Process $Exe -ArgumentList "`"$path`"" -PassThru
    $byId = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ProcessIdProperty, $app.Id)
    # Asked for its content while it is still being made, a window can look empty for good. So
    # take it anew once it is there.
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $seen = @()
    while ($clock.Elapsed.TotalSeconds -lt 30) {
        $seen += $root.FindAll('Children', $byId) | ForEach-Object { $_.Current.ClassName }
        $app.Refresh()
        if ($app.MainWindowHandle -ne 0) { break }
        Start-Sleep -Milliseconds 50
    }
    if ($app.MainWindowHandle -eq 0) { throw "no window; seen: $seen" }
    $script:window = [System.Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
    "opened $($window.Current.ClassName) after $($clock.ElapsedMilliseconds) ms; seen before: $($seen | Select-Object -Unique)"
    # The first query switches accessibility on; the tree follows with a later frame.
    $null = Get-Names
    Start-Sleep 1
}

try {
    # A window that a screen reader finds empty now and then would be missed by one try.
    foreach ($round in 1..10) {
        Open-Window "$work\folder"
        Assert-Name "folder row, round $round" 'Ảnh, Thư mục, 1 trong 3'
        $app.Kill()
        $app.WaitForExit()
    }

    Open-Window "$work\folder"
    Assert-Name 'folder row' 'Ảnh, Thư mục, 1 trong 3'
    Assert-Name 'file row' 'Báo cáo\.txt, TXT, 2 trong 3'
    Assert-Name 'status line' '3 mục'
    '--- everything in the window:'; Get-Names
    & $FmBench watch --pid $app.Id --seconds 5 --out "$work/idle.json" --max-mb 100 --max-cpu 25 --max-sockets 0
    if ($LASTEXITCODE -ne 0) { throw 'the idle program uses too much' }

    [System.Windows.Forms.SendKeys]::SendWait('^f')
    [System.Windows.Forms.SendKeys]::SendWait('bao')
    Assert-Name 'filtered list' 'Báo cáo\.txt, TXT, 1 trong 1'
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
    Assert-Name 'whole list again' 'zebra\.md, MD, 3 trong 3'
    [System.Windows.Forms.SendKeys]::SendWait('%{UP}')
    Assert-Name 'parent folder' 'folder, Thư mục, \d+ trong \d+'
    if ($app.HasExited) { throw "the program stopped with exit code $($app.ExitCode)" }
    $app.Kill()

    Open-Window 'C:\there is no such folder'
    Assert-Name 'error for a missing folder' 'không tồn tại'
    [System.Windows.Forms.SendKeys]::SendWait('%{UP}')
    Assert-Name 'way out of a missing folder' 'Thư mục, 1 trong \d+'
    $app.Kill()

    & $FmBench tree "$work/many" --count 20000 --seed 1
    $run = Start-Process $BenchExe -PassThru -ArgumentList "`"$work\many`"", '--trace', "$work/trace.csv", '--autoscroll', '5', '--frames', "$work/frames.csv"
    if (-not $run.WaitForExit(60000)) { $run.Kill(); throw 'the measured run did not finish' }
    '--- trace.csv'; Get-Content "$work/trace.csv"
    & $FmBench frames "$work/frames.csv" --refresh-hz 60
    if ($LASTEXITCODE -eq 2) { throw 'no frames were measured' }
    & $FmBench list "$work/many" --runs 3 --out "$work/list.json"
    if ($LASTEXITCODE -ne 0) { throw 'listing was not measured' }
}
finally {
    if ($app -and -not $app.HasExited) { $app.Kill() }
    Remove-Item -Recurse -Force $work
}
exit 0
