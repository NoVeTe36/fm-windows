# Uses the real window on the CI desktop and prints what a screen reader would find in it.
# CI has no GPU: the times show that measuring works, not how fast the program is.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$BenchExe, [Parameter(Mandatory)][string]$FmBench)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') {
    throw 'This presses keys such as Delete in whatever window has them, and is only for the build machine on GitHub.'
}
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

function Assert-Count($what, $type, $count) {
    foreach ($try in 1..20) {
        $found = @((Get-Names) -match "^$type \| ").Count
        if ($found -eq $count) { "ok: $what"; return }
        Start-Sleep -Milliseconds 500
    }
    "--- the window holds:"; Get-Names
    throw "wrong number: $what ($found of type $type instead of $count)"
}

# What the window says is not enough where files change.
function Assert-File($what, $path, $content) {
    foreach ($try in 1..20) {
        if ($null -eq $content) {
            if (-not (Test-Path -LiteralPath $path)) { "ok: $what"; return }
        }
        elseif ((Get-Content -LiteralPath $path -Raw -ErrorAction SilentlyContinue) -eq $content) {
            "ok: $what"; return
        }
        Start-Sleep -Milliseconds 500
    }
    Get-ChildItem $work -Recurse | ForEach-Object FullName
    '--- the window holds:'; Get-Names
    throw "wrong on the disk: $what ($path)"
}

function Send-Keys($keys) {
    [System.Windows.Forms.SendKeys]::SendWait($keys)
}

function Measure-Handles {
    $null = & $FmBench watch --pid $app.Id --seconds 1 --out "$work/handles.json"
    if ($LASTEXITCODE -ne 0) { throw 'the handles were not counted' }
    $report = Get-Content "$work/handles.json" | ConvertFrom-Json
    [pscustomobject]@{ Handles = $report.handles_max; Gdi = $report.gdi_objects_max }
}

function Switch-Tabs($count) {
    foreach ($ix in 1..$count) { Send-Keys '^t'; Start-Sleep -Milliseconds 100 }
    Assert-Count "$count more tabs" 'TabItem' ($count + 1)
    foreach ($ix in 1..$count) { Send-Keys '^w'; Start-Sleep -Milliseconds 100 }
    Assert-Count 'one tab again' 'TabItem' 1
    # What the last tabs still had to do ends now.
    Start-Sleep 3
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

    Send-Keys '^f'
    Send-Keys 'bao'
    Assert-Name 'filtered list' 'Báo cáo\.txt, TXT, 1 trong 1'
    Send-Keys '{ESC}'
    Assert-Name 'whole list again' 'zebra\.md, MD, 3 trong 3'
    Send-Keys '%{UP}'
    Assert-Name 'parent folder' 'folder, Thư mục, \d+ trong \d+'

    # What Explorer has too: places at the side, the parts of the address, commands, a menu.
    Send-Keys '%{LEFT}'
    Assert-Name 'the drives at the side' 'TreeItem \| .*\(C:\)'
    Assert-Name 'a part of the address' 'Hyperlink \| .*\(C:\)|Hyperlink \| folder'
    Assert-Name 'a command' 'Button \| Xóa vào Thùng rác'
    Send-Keys '{HOME}+{F10}'
    Assert-Name 'the menu of a row' 'MenuItem \| Mở trong tab mới'
    Send-Keys '{ESC}'
    Assert-Count 'no menu any more' 'MenuItem' 0
    Assert-Name 'the menu changed nothing' 'zebra\.md, MD, 3 trong 3'
    Send-Keys '%{UP}'
    Assert-Name 'parent folder again' 'folder, Thư mục, \d+ trong \d+'

    # A second tab stays in the parent folder, the first one goes back to where it was.
    Send-Keys '%{LEFT}'
    Assert-Name 'back in the folder' 'zebra\.md, MD, 3 trong 3'
    Assert-Count 'one tab' 'TabItem' 1
    Send-Keys '^t'
    Assert-Count 'a second tab' 'TabItem' 2
    Send-Keys '%{UP}'
    Assert-Name 'parent folder in the second tab' 'folder, Thư mục, \d+ trong \d+'
    Send-Keys '^{TAB}'
    Assert-Name 'first tab again' 'zebra\.md, MD, 3 trong 3'
    Assert-Count 'one list' 'List' 1
    Send-Keys '^\'
    Assert-Count 'two lists side by side' 'List' 2
    Assert-Count 'a tab in the second pane' 'TabItem' 3
    Send-Keys '{F6}'
    Send-Keys '^\'
    Assert-Count 'one pane again' 'List' 1
    Send-Keys '^{TAB}'
    Assert-Name 'parent folder once more' 'folder, Thư mục, \d+ trong \d+'
    Send-Keys '^w'
    Assert-Count 'one tab left' 'TabItem' 1
    Assert-Name 'the folder is still there' 'zebra\.md, MD, 3 trong 3'

    'c' | Set-Content "$work/folder/mới.txt"
    Assert-Name 'a new file, without F5' 'mới\.txt, TXT, \d trong 4'
    Remove-Item "$work/folder/mới.txt"
    Assert-Name 'a deleted file is gone, without F5' 'zebra\.md, MD, 3 trong 3'

    # The first round starts what then stays, such as threads that are used again.
    Switch-Tabs 5
    $before = Measure-Handles
    Switch-Tabs 50
    $after = Measure-Handles
    "handles: $($before.Handles) then $($after.Handles); GDI objects: $($before.Gdi) then $($after.Gdi)"
    if ($after.Handles -gt $before.Handles + 20) { throw 'closed tabs leave handles behind' }
    if ($after.Gdi -gt $before.Gdi + 20) { throw 'closed tabs leave GDI objects behind' }
    if ($app.HasExited) { throw "the program stopped with exit code $($app.ExitCode)" }
    $app.Kill()

    # Two panes, with a file of the same name in both.
    $from = "$work\ops\from"; $to = "$work\ops\to"
    New-Item -ItemType Directory $from, $to | Out-Null
    foreach ($name in 'a.txt', 'b.txt', 'c.txt', 'd.txt') { Set-Content "$from\$name" "new $name" -NoNewline }
    Set-Content "$to\a.txt" 'old a.txt' -NoNewline
    Open-Window $from
    Assert-Name 'the files to copy' 'd\.txt, TXT, 4 trong 4'
    Send-Keys '^\'
    Assert-Count 'a pane to copy to' 'List' 2
    Send-Keys '^l'
    Send-Keys '^a'
    [System.Windows.Forms.SendKeys]::SendWait(($to -replace '([+^%~(){}\[\]])', '{$1}'))
    Send-Keys '{ENTER}'
    Assert-Name 'the other folder' 'a\.txt, TXT, 1 trong 1'
    Send-Keys '{F6}'
    Send-Keys '{HOME}+{DOWN}+{DOWN}'
    Assert-Name 'three files are chosen' 'đã chọn 3'
    Send-Keys '^+c'
    Assert-Name 'a question about the same name' 'Button \| Thay thế'
    Assert-File 'nothing was replaced unasked' "$to\a.txt" 'old a.txt'
    Send-Keys '{TAB}{TAB}{ENTER}'
    foreach ($name in 'a.txt', 'b.txt', 'c.txt') { Assert-File "$name was copied" "$to\$name" "new $name" }
    Assert-File 'the original stays' "$from\a.txt" 'new a.txt'
    Assert-Name 'the copies show in the other pane' 'c\.txt, TXT, 3 trong 3'

    Send-Keys '{HOME}{DELETE}'
    Assert-File 'a.txt left its folder' "$from\a.txt" $null
    $bin = Join-Path (Split-Path -Qualifier $work) "\`$Recycle.Bin\$([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)"
    $kept = Get-ChildItem -LiteralPath $bin -Force -Filter '$R*.txt' | Where-Object { (Get-Content -LiteralPath $_.FullName -Raw) -eq 'new a.txt' }
    if (-not $kept) { throw 'a.txt is not in the Recycle Bin' }
    'ok: a.txt is in the Recycle Bin'

    Assert-Name 'three files are left' 'd\.txt, TXT, 3 trong 3'
    Send-Keys '{HOME}{F2}'
    Assert-Name 'a field for the name' 'Tên mới của b\.txt'
    Send-Keys 'renamed{ENTER}'
    Assert-File 'the new name' "$from\renamed.txt" 'new b.txt'
    Assert-File 'the old name is gone' "$from\b.txt" $null

    Send-Keys '^+n'
    Assert-Name 'a field for the new folder' 'Tên thư mục mới'
    Send-Keys 'made{ENTER}'
    Assert-Name 'the new folder' 'made, Thư mục, 1 trong 4'
    if (-not (Test-Path "$from\made" -PathType Container)) { throw 'the new folder is not on the disk' }
    $left = (Get-ChildItem $from, $to -Force).Name | Sort-Object
    if ("$left" -ne 'a.txt b.txt c.txt c.txt d.txt made renamed.txt') { throw "something else is there: $left" }
    'ok: nothing else changed'
    $app.Kill()

    Open-Window 'C:\there is no such folder'
    Assert-Name 'error for a missing folder' 'không tồn tại'
    Send-Keys '%{UP}'
    Assert-Name 'way out of a missing folder' 'Thư mục, 1 trong \d+'
    $app.Kill()

    # Finding a file three folders down, and looking into it and a picture.
    $deep = "$work\find\một\hai\ba"
    New-Item -ItemType Directory $deep | Out-Null
    "xin chào`ndòng hai" | Set-Content "$deep\Báo cáo.txt" -Encoding utf8
    Add-Type -AssemblyName System.Drawing
    $bitmap = [System.Drawing.Bitmap]::new(400, 300)
    $bitmap.Save("$deep\Báo cáo.png", [System.Drawing.Imaging.ImageFormat]::Png)
    $bitmap.Dispose()
    Open-Window "$work\find"
    Assert-Name 'the top folder' 'một, Thư mục, 1 trong 1'
    # The preview beside the lists shows the picture too, and would stay.
    Send-Keys '%p'
    Assert-Count 'no preview beside the lists' 'Separator' 0
    Send-Keys '^+f'
    Assert-Name 'a field to search in' 'Tìm trong mọi thư mục con'
    Send-Keys 'bao cao'
    Assert-Name 'the text three folders down' 'Báo cáo\.txt, TXT, .*2 trong 2'
    Send-Keys '{ENTER}{END}'
    Send-Keys ' '
    Assert-Name 'a preview' 'Xem trước Báo cáo\.txt'
    Assert-Name 'the text in it' 'Nội dung văn bản'
    Send-Keys '{UP}'
    Assert-Name 'the preview follows' 'Xem trước Báo cáo\.png'
    Assert-Name 'the picture' 'Hình ảnh'
    & $FmBench watch --pid $app.Id --seconds 2 --out "$work/preview.json" --max-mb 150 --max-cpu 50 --max-sockets 0
    if ($LASTEXITCODE -ne 0) { throw 'the preview uses too much' }
    Send-Keys '{ESC}'
    Assert-Count 'no preview any more' 'Image' 0
    $helpers = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($app.Id)")
    if ($helpers) { throw "still running: $($helpers.CommandLine)" }
    'ok: no helper is left'
    Send-Keys '^+{ENTER}'
    Assert-Name 'the folder of what was found' 'Báo cáo\.txt, TXT, 2 trong 2'
    $app.Kill()

    & $FmBench tree "$work/many" --count 20000 --seed 1
    $run = Start-Process $BenchExe -PassThru -ArgumentList "`"$work\many`"", '--trace', "$work/trace.csv", '--switch-tab', '--new-file', "`"$work\many\zz-new.txt`"", '--autoscroll', '5', '--frames', "$work/frames.csv"
    if (-not $run.WaitForExit(60000)) { $run.Kill(); throw 'the measured run did not finish' }
    '--- trace.csv'; $trace = Get-Content "$work/trace.csv"; $trace
    foreach ($event in 'first_row', 'complete', 'switch_tab', 'new_file') {
        if (-not ($trace -match "^$event,\d")) { throw "$event was not measured" }
    }
    if (Test-Path "$work/many/zz-new.txt") { throw 'the measured file was left behind' }
    & $FmBench frames "$work/frames.csv" --refresh-hz 60
    if ($LASTEXITCODE -eq 2) { throw 'no frames were measured' }
    & $FmBench tree "$work/copied" --count 10000 --seed 2
    New-Item -ItemType Directory "$work/target" | Out-Null
    $run = Start-Process $BenchExe -PassThru -ArgumentList "`"$work\many`"", '--autoscroll', '5', '--frames', "$work/copying.csv", '--copy', "`"$work\copied`"", "`"$work\target`""
    if (-not $run.WaitForExit(120000)) { $run.Kill(); throw 'copying while scrolling did not finish' }
    $copied = (Get-ChildItem "$work/target/copied" -Force).Count
    if ($copied -ne 10000) { throw "only $copied files were copied while scrolling" }
    '--- frames while copying 10000 files'
    & $FmBench frames "$work/copying.csv" --refresh-hz 60
    if ($LASTEXITCODE -eq 2) { throw 'no frames were measured while copying' }
    & $FmBench copy --files 1000 --size 4096 --out "$work/copy.json"
    if ($LASTEXITCODE -ne 0) { throw 'copying was not measured' }

    & $FmBench list "$work/many" --runs 3 --out "$work/list.json"
    if ($LASTEXITCODE -ne 0) { throw 'listing was not measured' }

    foreach ($ix in 1..20) { & $FmBench tree "$work/wide/$ix/deep" --count 1000 --seed $ix }
    & $FmBench find "$work/wide" --name a --runs 5 --out "$work/find.json"
    if ($LASTEXITCODE -ne 0) { throw 'finding was not measured' }
}
finally {
    if ($app -and -not $app.HasExited) { $app.Kill() }
    Remove-Item -Recurse -Force $work
}
exit 0
