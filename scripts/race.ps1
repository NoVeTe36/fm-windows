Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$all = [System.Windows.Automation.Condition]::TrueCondition
foreach ($exe in 'fm-old', 'fm-new', 'fm-old', 'fm-new') {
    $empty = 0; $healed = 0
    foreach ($round in 1..25) {
        $app = Start-Process "target/$exe.exe" -ArgumentList 'C:\' -PassThru
        $byId = New-Object System.Windows.Automation.PropertyCondition($A::ProcessIdProperty, $app.Id)
        $clock = [Diagnostics.Stopwatch]::StartNew()
        do { $window = $A::RootElement.FindFirst('Children', $byId) } while (-not $window -and $clock.Elapsed.TotalSeconds -lt 10)
        $found = $clock.ElapsedMilliseconds
        $count = 0
        foreach ($try in 1..12) {
            $count = $window.FindAll('Descendants', $all).Count
            if ($count -gt 5) { break }
            Start-Sleep -Milliseconds 250
        }
        if ($count -le 5) {
            $empty++
            $app.Refresh()
            $again = $A::FromHandle($app.MainWindowHandle)
            Start-Sleep 1
            $fresh = $again.FindAll('Descendants', $all).Count
            if ($fresh -gt 5) { $healed++ }
            "$exe round ${round}: found after $found ms, $count elements, taken anew $fresh"
        }
        $app.Kill(); $app.WaitForExit()
    }
    "== ${exe}: empty $empty of 25, not empty when taken anew $healed"
}
