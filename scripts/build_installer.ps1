# Build a self-contained Windows setup from the portable staging directory.
[CmdletBinding()]
param([string]$PackageDir = 'release-pkg', [string]$OutputDir = 'installer-output', [string]$Iscc)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$package = (Resolve-Path -LiteralPath $PackageDir).Path
foreach ($required in @('zapret2.exe','zapret2-svc.exe','zapret2-logon.exe','bin\winws2.exe','bin\WinDivert64.sys','strategies\zapret-lib.lua','LICENSE')) {
    if (!(Test-Path -LiteralPath (Join-Path $package $required) -PathType Leaf)) { throw "Incomplete package: $required" }
}
$version = (Get-Content -LiteralPath (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version
if ($version -notmatch '^\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?$') { throw 'Invalid app version' }
$output = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)).FullName
$toolRoot = if ($env:RUNNER_TEMP) { Join-Path $env:RUNNER_TEMP 'zapret-installer-tools' } else { Join-Path $env:LOCALAPPDATA 'Temp\opencode\installer-tools' }
[void][IO.Directory]::CreateDirectory($toolRoot)
if (!$Iscc) {
    $Iscc = Join-Path $toolRoot 'inno-6.7.4\ISCC.exe'
    if (!(Test-Path -LiteralPath $Iscc)) {
        $compilerSetup = Join-Path $toolRoot 'innosetup-6.7.4.exe'
        if (!(Test-Path -LiteralPath $compilerSetup)) {
            Invoke-WebRequest 'https://github.com/jrsoftware/issrc/releases/download/is-6_7_4/innosetup-6.7.4.exe' -OutFile $compilerSetup -UseBasicParsing
        }
        $expected = 'a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c'
        if ((Get-FileHash -LiteralPath $compilerSetup -Algorithm SHA256).Hash -ne $expected) { throw 'Inno Setup SHA-256 mismatch' }
        $process = Start-Process -FilePath $compilerSetup -ArgumentList @('/CURRENTUSER','/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/SP-','/NOICONS',('/DIR="' + (Split-Path -Parent $Iscc) + '"')) -Wait -PassThru
        if ($process.ExitCode -ne 0) { throw "Compiler setup failed: $($process.ExitCode)" }
    }
}
$webview = Join-Path $toolRoot 'MicrosoftEdgeWebview2Setup.exe'
if (!(Test-Path -LiteralPath $webview)) {
    Invoke-WebRequest 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $webview -UseBasicParsing
}
$signature = Get-AuthenticodeSignature -LiteralPath $webview
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation(?:,|$)') {
    throw 'Microsoft WebView2 bootstrapper signature is not valid'
}
& $Iscc '/Qp' "/DPackageDir=$package" "/DOutputDir=$output" "/DAppVersion=$version" "/DWebViewSetup=$webview" (Join-Path $root 'installer\windows.iss')
if ($LASTEXITCODE -ne 0) { throw "Installer compilation failed: $LASTEXITCODE" }
$setup = Join-Path $output "zapret2-v$version-windows-x64-setup.exe"
if (!(Test-Path -LiteralPath $setup)) { throw 'Installer output missing' }
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo($setup)
$numeric = ($version -split '-', 2)[0] + '.0'
$fileNumeric = @($info.FileMajorPart, $info.FileMinorPart, $info.FileBuildPart, $info.FilePrivatePart) -join '.'
$productNumeric = @($info.ProductMajorPart, $info.ProductMinorPart, $info.ProductBuildPart, $info.ProductPrivatePart) -join '.'
# Inno Setup pads PE strings and limits FileVersion to 20 and ProductVersion to 50 characters.
if ($fileNumeric -cne $numeric -or $productNumeric -cne $numeric -or
    ([string]$info.FileVersion).TrimEnd() -cne $version.Substring(0, [Math]::Min(20, $version.Length)) -or
    ([string]$info.ProductVersion).TrimEnd() -cne $version.Substring(0, [Math]::Min(50, $version.Length))) {
    throw "Installer version mismatch: expected $version ($numeric), got $($info.FileVersion) ($fileNumeric), $($info.ProductVersion) ($productNumeric)"
}
$hash = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText("$setup.sha256", "$hash  $([IO.Path]::GetFileName($setup))`n", [Text.UTF8Encoding]::new($false))
Get-Item -LiteralPath $setup | Select-Object FullName,Length
