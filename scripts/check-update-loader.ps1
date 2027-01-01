# 1.7.0 copies just the candidate GUI to TEMP for --apply-update. Windows
# resolves static imports before the helper can read its plan or roll back.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$file = (Resolve-Path -LiteralPath $Exe).Path
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$dumpbin = Get-Command dumpbin.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1
if (!$dumpbin -and (Test-Path -LiteralPath $vswhere)) {
    $dumpbin = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
}
if ($dumpbin) {
    $imports = & $dumpbin /nologo /dependents $file
} else {
    $imports = & objdump.exe -p $file
}
if ($LASTEXITCODE -ne 0 -or !($imports -match '\bkernel32\.dll\b')) {
    throw "Cannot inspect Windows imports for $file"
}
if ($imports -match '\bWebView2Loader\.dll\b') {
    throw 'This GUI requires WebView2Loader.dll. Use the MSVC build for updates from 1.7.0.'
}
Write-Output 'Standalone updater: no WebView2Loader.dll import.'
