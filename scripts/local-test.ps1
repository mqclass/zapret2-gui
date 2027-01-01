# Windows PowerShell 5.1 / pwsh. Double-click local-test-hidden.vbs for a windowless run.
[CmdletBinding()]
param([switch]$Quick, [switch]$Json, [string]$LogDir, [string]$Engine)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (!$LogDir) { $LogDir = Join-Path $root 'logs' }
$dir = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($LogDir))
$log = Join-Path $dir.FullName ('local-test-{0}-{1}.log' -f (Get-Date -Format yyyyMMdd-HHmmss-fff), $PID)
Set-Content -LiteralPath $log -Encoding UTF8 -Value "START $root"
try {
    if ($PSBoundParameters.ContainsKey('Engine')) {
        if ($Quick) { throw '-Engine requires a full run. Remove -Quick.' }
        if (!(Test-Path -LiteralPath $Engine -PathType Leaf)) { throw "Engine not found: $Engine" }
        $env:ZAPRET_TEST_ENGINE = (Resolve-Path -LiteralPath $Engine).Path
    }
    $tools = Join-Path $env:USERPROFILE 'Tools\localtest'
    if (!(Get-Command node.exe -ErrorAction SilentlyContinue)) {
        $node = Get-ChildItem "$tools\node\*\node.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
        if (!$node) { throw 'Node.js is required. Install Node 20 or later.' }
        $env:Path = "$($node.DirectoryName);$env:Path"
    }
    if (!(Get-Command cargo.exe -ErrorAction SilentlyContinue) -and (Test-Path "$tools\cargo\bin\cargo.exe")) {
        $env:CARGO_HOME = "$tools\cargo"
        $env:RUSTUP_HOME = "$tools\rustup"
        $env:Path = "$tools\cargo\bin;$tools\mingw\mingw64\bin;$env:Path"
    }
    $options = @()
    if ($Quick) { $options += '--quick' }
    if ($Json) { $options += '--json' }
    & node.exe "$PSScriptRoot\local-test.mjs" $log @options
    exit $LASTEXITCODE
} catch {
    Add-Content -LiteralPath $log -Encoding UTF8 -Value "FAIL $_"
    throw
}
