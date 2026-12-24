# Makes three small virtual drives for the tests that need another file system or a Recycle
# Bin of their own, or that go away. Only for the build machine on GitHub, which is thrown away afterwards.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') {
    throw 'This makes virtual drives and is only for the build machine on GitHub.'
}

function New-TestVolume([string]$Name, [int]$Megabytes, [string]$Format, [string]$Letter) {
    $file = Join-Path $env:RUNNER_TEMP "$Name.vhdx"
    $script = Join-Path $env:RUNNER_TEMP "$Name.txt"
    @(
        "create vdisk file=`"$file`" maximum=$Megabytes type=expandable"
        "select vdisk file=`"$file`""
        'attach vdisk'
        'create partition primary'
        "format fs=$Format quick label=$Name"
        "assign letter=$Letter"
    ) | Set-Content $script -Encoding ascii
    diskpart /s $script
    if ($LASTEXITCODE -ne 0) { throw "diskpart failed for $Name" }
    if (-not (Test-Path "${Letter}:\")) { throw "drive $Letter did not appear" }
}

New-TestVolume 'FMFAT' 64 'fat32' 'T'
New-TestVolume 'FMNTFS' 128 'ntfs' 'U'
New-TestVolume 'FMPULL' 64 'ntfs' 'V'
"FM_TEST_VOLUME=T:\" | Add-Content $env:GITHUB_ENV
"FM_TEST_BIN_VOLUME=U:\" | Add-Content $env:GITHUB_ENV
"FM_TEST_PULLED_VOLUME=V:\" | Add-Content $env:GITHUB_ENV
"FM_TEST_PULLED_IMAGE=$(Join-Path $env:RUNNER_TEMP 'FMPULL.vhdx')" | Add-Content $env:GITHUB_ENV
