# Validate launch policy locally; execute only an inert fixture on disposable CI.
[CmdletBinding()]
param(
    [string]$InstallerScript = (Join-Path $PSScriptRoot '../installer/windows.iss'),
    [switch]$CompileFixture,
    [switch]$RunFixture
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$text = Get-Content -LiteralPath $InstallerScript -Raw -Encoding UTF8
$section = [regex]::Match($text, '(?ims)^\[Run\]\s*\r?\n(.*?)(?=^\[|\z)').Groups[1].Value
$entries = @($section -split '\r?\n' | Where-Object { $_ -match '^Filename:\s*"\{app\}\\zapret2\.exe";' })
if ($entries.Count -ne 1) { throw 'Expected one installer launch entry for zapret2.exe' }
$entry = $entries[0]
$flags = @([regex]::Match($entry, '(?i)(?:^|;)\s*Flags:\s*([^;]+)').Groups[1].Value -split '\s+' | Where-Object { $_ })
$manifest = [xml](Get-Content -LiteralPath (Join-Path $root 'src-tauri/app.manifest') -Raw)
$level = $manifest.SelectSingleNode("//*[local-name()='requestedExecutionLevel']").level
if ($level -ne 'requireAdministrator') { throw 'Review installer launch policy: the GUI execution level changed' }
foreach ($required in @('shellexec', 'runasoriginaluser', 'postinstall', 'skipifsilent', 'nowait')) {
    if ($flags -notcontains $required) { throw "Installer launch requires $required; CreateProcess cannot elevate the GUI (error 740)" }
}
if ($flags -contains 'runascurrentuser') { throw 'Installer must preserve the original user when requesting elevation' }
if ($entry -notmatch '(?i)(?:^|;)\s*WorkingDir:\s*"\{app\}"(?:;|$)') { throw 'Installer launch must use the application directory' }
Write-Output 'PASS installer launch: shell elevation, original user, explicit working directory, silent installs skip launch'
if (!$RunFixture -and !$CompileFixture) { return }

# Never display UAC, install anything, or run a product binary on a workstation.
if ($RunFixture) {
    if ($env:CI -ne 'true' -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
        throw 'Installer launch fixture requires a disposable GitHub-hosted runner'
    }
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Installer launch fixture requires an elevated CI runner' }
}
$toolRoot = if ($env:RUNNER_TEMP) { Join-Path $env:RUNNER_TEMP 'zapret-installer-tools' } else { Join-Path $env:LOCALAPPDATA 'Temp/opencode/installer-tools' }
$iscc = Join-Path $toolRoot 'inno-6.7.4/ISCC.exe'
$csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
foreach ($tool in @($iscc, $csc)) { if (!(Test-Path -LiteralPath $tool -PathType Leaf)) { throw "Missing fixture compiler: $tool" } }
$sandboxRoot = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$sandbox = Join-Path $sandboxRoot ('installer-launch-' + [guid]::NewGuid().ToString('N'))
$appDir = Join-Path $sandbox 'application with spaces'
$output = Join-Path $sandbox 'compiled setup'
$null = [IO.Directory]::CreateDirectory($sandbox)
$payload = Join-Path $sandbox 'zapret2.exe'
$source = Join-Path $sandbox 'LaunchProof.cs'
@'
using System;
using System.IO;
using System.Security.Principal;
internal static class LaunchProof {
    [STAThread] private static void Main() {
        bool elevated = new WindowsPrincipal(WindowsIdentity.GetCurrent())
            .IsInRole(WindowsBuiltInRole.Administrator);
        File.WriteAllLines(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "launch-proof.txt"),
            new string[] { Environment.CurrentDirectory, elevated.ToString() });
    }
}
'@ | Set-Content -LiteralPath $source -Encoding UTF8
& $csc '/nologo' '/target:winexe' ("/out:$payload") ("/win32manifest:$(Join-Path $root 'src-tauri/app.manifest')") $source
if ($LASTEXITCODE -ne 0) { throw 'Cannot compile inert launch fixture' }

# Omit only interactive gating and checkbox description to exercise the real
# production launch entry without clicking a wizard on the CI runner.
$fixtureFlags = ($flags | Where-Object { $_ -notin @('postinstall', 'skipifsilent') }) -join ' '
$fixtureEntry = [regex]::Replace($entry, '(?i);\s*Description:\s*"[^"]*"', '')
$fixtureEntry = [regex]::Replace($fixtureEntry, '(?i)(Flags:\s*)[^;]+', { param($match) $match.Groups[1].Value + $fixtureFlags })
$fixtureScript = Join-Path $sandbox 'launch.iss'
@"
[Setup]
AppName=Installer launch regression fixture
AppVersion=1.0
AppId=zapret-launch-$([guid]::NewGuid().ToString('N'))
DefaultDirName=$appDir
OutputDir=$output
OutputBaseFilename=launch-fixture
PrivilegesRequired=admin
Uninstallable=no
CreateUninstallRegKey=no
DisableDirPage=yes
DisableProgramGroupPage=yes
[Files]
Source: "$payload"; DestDir: "{app}"
[Run]
$fixtureEntry
"@ | Set-Content -LiteralPath $fixtureScript -Encoding UTF8
& $iscc '/Qp' $fixtureScript | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Cannot compile installer launch fixture' }
if (!$RunFixture) { Write-Output 'PASS fixture compiles; installer and payload were not executed'; return }
$setup = Join-Path $output 'launch-fixture.exe'
$log = Join-Path $sandbox 'launch.log'
$process = Start-Process -FilePath $setup -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/SP-', '/NORESTART', ('/DIR="' + $appDir + '"'), ('/LOG="' + $log + '"')) -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Installer fixture failed: $($process.ExitCode); log: $log" }
$marker = Join-Path $appDir 'launch-proof.txt'
$deadline = [DateTime]::UtcNow.AddSeconds(15)
while (!(Test-Path -LiteralPath $marker) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 100 }
if (!(Test-Path -LiteralPath $marker)) { throw "Installer never launched its payload; log: $log" }
$proof = @(Get-Content -LiteralPath $marker)
if ($proof.Count -ne 2 -or $proof[0].TrimEnd('\') -ine $appDir.TrimEnd('\') -or $proof[1] -cne 'True') {
    throw 'Installer payload did not run elevated in its application directory'
}
Write-Output 'PASS compiled installer launch: inert requireAdministrator EXE started in a path with spaces; working directory and elevation verified'
Write-Output 'LIMIT: elevated CI fixture does not test interactive UAC consent under a standard user account'
