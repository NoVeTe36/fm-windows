# Runs a list program on the CI desktop: scrolls, types in the filter, and records what it sees.
# The numbers come from a virtual machine without a GPU. They show that it works, not how fast.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Bench, [Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes

function Save-Screen($name) {
    $area = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = New-Object System.Drawing.Bitmap $area.Width, $area.Height
    $graphics = [System.Drawing.Graphics]::FromImage($image)
    $graphics.CopyFromScreen($area.Location, [System.Drawing.Point]::Empty, $area.Size)
    $image.Save("$Out/$name.png")
    $graphics.Dispose(); $image.Dispose()
}

# What a screen reader would find in the window.
function Save-Names($name) {
    $window.FindAll('Descendants', [System.Windows.Automation.Condition]::TrueCondition) |
        Select-Object -First 60 | ForEach-Object { "$($_.Current.ControlType.ProgrammaticName) | $($_.Current.Name)" } |
        Out-File "$Out/$name.txt" -Encoding utf8
}

$scroll = Start-Process $Exe -ArgumentList '--autoscroll', '5', '--frames', "$Out/frames.csv" -PassThru -RedirectStandardError "$Out/scroll-stderr.txt"
if (-not $scroll.WaitForExit(60000)) { $scroll.Kill(); throw 'autoscroll did not finish' }
& $Bench frames "$Out/frames.csv" --refresh-hz 60 | Tee-Object "$Out/frames.txt"

$app = Start-Process $Exe -PassThru -RedirectStandardError "$Out/stderr.txt"
try {
    Start-Sleep 5
    Save-Screen 'start'
    & $Bench watch --pid $app.Id --seconds 5 --out "$Out/idle.json"

    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $byId = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ProcessIdProperty, $app.Id)
    $window = $root.FindFirst('Children', $byId)
    Start-Sleep 1
    # The first query switches accessibility on; the tree follows with a later frame.
    $null = $window.FindAll('Descendants', [System.Windows.Automation.Condition]::TrueCondition)
    Start-Sleep 2
    Save-Names 'accessibility'

    [System.Windows.Forms.SendKeys]::SendWait('^f')
    Start-Sleep 1
    [System.Windows.Forms.SendKeys]::SendWait('pdf')
    Start-Sleep 2
    Save-Screen 'filtered'
    Save-Names 'filtered'
    [System.Windows.Forms.SendKeys]::SendWait('{DOWN}{END}')
    Start-Sleep 1
    Save-Screen 'end'
    Save-Names 'end'
    if ($app.HasExited) { throw "the program stopped with exit code $($app.ExitCode)" }
}
finally {
    if (-not $app.HasExited) { $app.Kill() }
    foreach ($name in 'scroll-stderr', 'stderr', 'accessibility', 'filtered', 'end') {
        "--- $name"
        Get-Content "$Out/$name.txt" -ErrorAction SilentlyContinue
    }
}
