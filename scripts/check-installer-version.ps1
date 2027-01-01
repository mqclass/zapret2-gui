# PE metadata test using the tools already cached by build_installer.ps1.
# Only ISCC runs; the installers are read as data.
$ErrorActionPreference = 'Stop'
$source = Split-Path -Parent $PSScriptRoot
$tools = if ($env:RUNNER_TEMP) { Join-Path $env:RUNNER_TEMP 'zapret-installer-tools' } else { Join-Path $env:LOCALAPPDATA 'Temp\opencode\installer-tools' }
$iscc = Join-Path $tools 'inno-6.7.4\ISCC.exe'
$bootstrapper = Join-Path $tools 'MicrosoftEdgeWebview2Setup.exe'
foreach ($file in $iscc, $bootstrapper) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing local installer tool: $file" }
}

$sandboxRoot = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { Join-Path $env:TEMP 'opencode' }
$sandbox = Join-Path $sandboxRoot ('installer-version-' + [guid]::NewGuid().ToString('N'))
$package = Join-Path $sandbox 'package with spaces'
$builder = Join-Path $sandbox 'scripts\build_installer.ps1'
$iss = Join-Path $sandbox 'installer\windows.iss'
$fixtureBootstrapper = Join-Path $sandbox 'zapret-installer-tools\MicrosoftEdgeWebview2Setup.exe'

function Build-Fixture([string]$Version, [string]$OutputDir) {
    # Preserve the builder's real signature verification. Never acquire tools here.
    function Invoke-WebRequest { throw 'Downloads are disabled in this test' }
    function Start-Process { throw 'Tool installation is disabled in this test' }

    [IO.File]::WriteAllText((Join-Path $sandbox 'package.json'), (@{ version = $Version } | ConvertTo-Json))
    & $builder -PackageDir $package -OutputDir $OutputDir -Iscc $iscc | Out-Null
}

function Check-Version([string]$Version, [string]$Numeric) {
    $output = Join-Path $sandbox $Numeric
    Build-Fixture $Version $output
    $setup = Join-Path $output "zapret2-v$Version-windows-x64-setup.exe"
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($setup)
    foreach ($field in 'File', 'Product') {
        $parts = foreach ($part in 'Major', 'Minor', 'Build', 'Private') { $info."$field${part}Part" }
        $text = $info."${field}Version".TrimEnd()
        # Inno Setup's PE text fields hold 20 and 50 characters respectively.
        $limit = if ($field -eq 'File') { 20 } else { 50 }
        $expected = if ($Version.Length -gt $limit) { $Version.Substring(0, $limit) } else { $Version }
        if (($parts -join '.') -cne $Numeric -or $text -cne $expected) {
            throw "${field}Version: expected '$expected' ($Numeric), got '$text' ($($parts -join '.'))"
        }
    }
    Write-Output "PASS $Version ($Numeric)"
}

$savedRunnerTemp, $savedTemp, $savedTmp = $env:RUNNER_TEMP, $env:TEMP, $env:TMP
$null = New-Item -ItemType Directory -Path $sandbox
try {
    $env:RUNNER_TEMP = $env:TEMP = $env:TMP = $sandbox
    foreach ($relative in 'scripts\build_installer.ps1', 'installer\windows.iss', 'src-tauri\icons\icon.ico', 'LICENSE') {
        $target = Join-Path $sandbox $relative
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
        Copy-Item -LiteralPath (Join-Path $source $relative) -Destination $target
    }
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($fixtureBootstrapper))
    Copy-Item -LiteralPath $bootstrapper -Destination $fixtureBootstrapper
    foreach ($name in 'zapret2.exe','zapret2-svc.exe','zapret2-logon.exe','bin\winws2.exe','bin\WinDivert64.sys','strategies\zapret-lib.lua','LICENSE') {
        $file = Join-Path $package $name
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file))
        [IO.File]::WriteAllText($file, "inert fixture: $name")
    }

    Push-Location -LiteralPath $sandbox
    try {
        Check-Version '1.8.0' '1.8.0.0'
        Check-Version '1.8.1-rc.2' '1.8.1.0'
        Check-Version '12.34.56-preview-long.1234567890123456789012345678901234567890' '12.34.56.0'

        $invalidOutput = Join-Path $sandbox 'invalid'
        try {
            Build-Fixture '1.8' $invalidOutput
            throw 'Builder accepted a version without a patch number'
        } catch {
            if ($_.Exception.Message -cne 'Invalid app version') { throw }
        }
        if (Test-Path -LiteralPath $invalidOutput) { throw 'Invalid version reached the output stage' }
        Write-Output 'PASS builder rejected invalid version 1.8 before compilation'

        # Keep the filename and numeric fields correct; break only ProductVersion.
        $scriptText = [IO.File]::ReadAllText($iss)
        $broken = $scriptText.Replace('VersionInfoProductTextVersion={#AppVersion}', 'VersionInfoProductTextVersion=0.0.0')
        if ($broken -ceq $scriptText) { throw 'Could not inject the wrong product version' }
        [IO.File]::WriteAllText($iss, $broken, [Text.Encoding]::UTF8)
        try {
            Build-Fixture '1.8.0' (Join-Path $sandbox 'mismatch')
            throw 'Builder accepted incorrect product metadata'
        } catch {
            if ($_.Exception.Message -notlike 'Installer version mismatch: expected 1.8.0 (*') { throw }
        }
        Write-Output 'PASS builder rejected incorrect product metadata'
    } finally { Pop-Location }
} finally {
    $env:RUNNER_TEMP, $env:TEMP, $env:TMP = $savedRunnerTemp, $savedTemp, $savedTmp
    Remove-Item -LiteralPath $sandbox -Recurse -Force
}
