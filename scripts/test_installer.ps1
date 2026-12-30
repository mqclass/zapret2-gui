# Run on a disposable Windows CI runner. Never launches the bypass engine.
[CmdletBinding()]
param([Parameter(Mandatory = $true)][string]$SetupPath)
$ErrorActionPreference = 'Stop'
if ($env:CI -ne 'true' -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Installer smoke test requires a disposable GitHub-hosted runner'
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (!([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Installer smoke test requires an elevated CI runner'
}
$uninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{9286B3B0-2F67-4730-B075-DA9D6F43EBC9}_is1'
foreach ($hive in @('HKLM:', 'HKCU:')) {
    if (Test-Path "$hive\$uninstallKey") { throw 'An installed copy already exists; refusing to modify it' }
}
$setup = (Resolve-Path -LiteralPath $SetupPath).Path
$testRoot = Join-Path $env:RUNNER_TEMP ('zapret-setup-' + [guid]::NewGuid().ToString('N'))
$appDir = Join-Path $testRoot 'application with spaces'
[void][IO.Directory]::CreateDirectory($testRoot)
function Run-Setup([string]$Executable, [string[]]$Arguments) {
    $process = Start-Process -FilePath $Executable -ArgumentList $Arguments -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Setup failed with exit code $($process.ExitCode); logs: $testRoot" }
}
function Require-File([string]$Relative) {
    if (!(Test-Path -LiteralPath (Join-Path $appDir $Relative) -PathType Leaf)) { throw "Missing installed file: $Relative" }
}
$installArgs = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/SP-', '/NORESTART', '/NOICONS', '/TASKS=', ('/DIR="' + $appDir + '"'))
Run-Setup $setup ($installArgs + ('/LOG="' + (Join-Path $testRoot 'install.log') + '"'))
foreach ($file in @('zapret2.exe', 'zapret2-svc.exe', 'zapret2-logon.exe', 'bin\winws2.exe', 'bin\WinDivert64.sys', 'strategies\zapret-lib.lua', 'installed.txt', 'unins000.exe', 'unins000.dat')) {
    Require-File $file
}
# Existing profiles, personal lists and learned domains must survive reinstall
# and removal byte-for-byte. Include data absent from the release package.
$personal = @('configs\app_settings.json', 'configs\custom_profiles.json', 'configs\network_profiles.json',
    'bin\lists\list-general-user.txt', 'bin\lists\list-auto.txt', 'bin\lists\private-user.txt', 'lists\list-general-user.txt')
$expected = @{}
foreach ($file in $personal) {
    $target = Join-Path $appDir $file
    [void][IO.Directory]::CreateDirectory((Split-Path -Parent $target))
    [IO.File]::WriteAllText($target, "test data: $file`r`n", [Text.UTF8Encoding]::new($false))
    $expected[$file] = (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash
}
Run-Setup $setup ($installArgs + ('/LOG="' + (Join-Path $testRoot 'upgrade.log') + '"'))
foreach ($file in $personal) {
    if ((Get-FileHash -LiteralPath (Join-Path $appDir $file) -Algorithm SHA256).Hash -ne $expected[$file]) { throw "Reinstall changed user data: $file" }
}
Run-Setup (Join-Path $appDir 'unins000.exe') @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', ('/LOG="' + (Join-Path $testRoot 'uninstall.log') + '"'))
foreach ($file in $personal) {
    if ((Get-FileHash -LiteralPath (Join-Path $appDir $file) -Algorithm SHA256).Hash -ne $expected[$file]) { throw "Uninstall changed user data: $file" }
}
foreach ($file in @('zapret2.exe', 'zapret2-svc.exe', 'bin\winws2.exe', 'installed.txt')) {
    if (Test-Path -LiteralPath (Join-Path $appDir $file)) { throw "Product file remained after uninstall: $file" }
}
if (Test-Path "HKLM:\$uninstallKey") { throw 'Uninstall registration remained' }
Write-Output "PASS installer: fresh install, reinstall, uninstall, user data preserved. Logs: $testRoot"
