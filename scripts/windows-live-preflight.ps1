# Read-only discovery and local backup before explicitly approved live tests.
# This script does not stop processes, start a driver or change app settings.
[CmdletBinding()]
param([Parameter(Mandatory = $true)][string]$OutputDir)
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (!([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Live preflight requires normal Windows UAC approval.'
}
$output = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)).FullName
$manifest = Join-Path $output 'preflight.json'
if (Test-Path -LiteralPath $manifest) { throw 'Preflight output already exists; choose a new directory.' }
try {
    $processes = @(Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('zapret2.exe','zapret2-svc.exe','winws.exe','winws2.exe','winws2-split.exe') })
    $gui = @($processes | Where-Object Name -eq 'zapret2.exe')
    if ($gui.Count -ne 1 -or !$gui[0].ExecutablePath) { throw 'Expected one identifiable working GUI; no changes made.' }
    $appDir = Split-Path -Parent $gui[0].ExecutablePath
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'zapret2-svc', [IO.Pipes.PipeDirection]::InOut, [IO.Pipes.PipeOptions]::Asynchronous)
    try {
        $pipe.Connect(3000)
        $writer = [IO.StreamWriter]::new($pipe, [Text.UTF8Encoding]::new($false), 1024, $true)
        $reader = [IO.StreamReader]::new($pipe)
        $writer.AutoFlush = $true
        $writer.WriteLine('{"cmd":"hello","version":2}')
        $read = $reader.ReadLineAsync()
        if (!$read.Wait(5000)) { throw 'Read-only handshake timed out.' }
        $hello = $read.Result | ConvertFrom-Json
        if ($hello.type -ne 'welcome') { throw 'Unexpected handshake reply.' }
    } finally { $pipe.Dispose() }
    $backup = [IO.Directory]::CreateDirectory((Join-Path $output 'original-backup')).FullName
    $saved = @()
    $sources = @((Join-Path $appDir 'configs'))
    if (!(Test-Path -LiteralPath $sources[0])) { $sources += Join-Path $env:LOCALAPPDATA 'zapret2\configs' }
    foreach ($source in $sources) {
        if (!(Test-Path -LiteralPath $source -PathType Container)) { continue }
        $target = Join-Path $backup ('configs-' + $saved.Count)
        Copy-Item -LiteralPath $source -Destination $target -Recurse
        $saved += @{ source=$source; backup=$target }
    }
    foreach ($dir in @('bin\lists','lists')) {
        $source = Join-Path $appDir $dir
        if (!(Test-Path -LiteralPath $source -PathType Container)) { continue }
        foreach ($file in Get-ChildItem -LiteralPath $source -File | Where-Object { $_.Name -like '*-user.txt' -or $_.Name -eq 'list-auto.txt' }) {
            $targetDir = [IO.Directory]::CreateDirectory((Join-Path $backup $dir)).FullName
            Copy-Item -LiteralPath $file.FullName -Destination $targetDir
            $saved += @{ source=$file.FullName; backup=(Join-Path $targetDir $file.Name) }
        }
    }
    $result = @{
        recorded_at=(Get-Date -Format o); app_version=$hello.app_version; app_dir=$appDir
        supervisor=$hello.status; backup=$saved
        processes=@($processes | Select-Object Name,ProcessId,ParentProcessId,ExecutablePath,CreationDate)
        hosts_sha256=(Get-FileHash -LiteralPath "$env:windir\System32\drivers\etc\hosts").Hash
        signatures=@(Get-ChildItem -LiteralPath (Join-Path $appDir 'bin') -File | Where-Object Name -in @('WinDivert64.sys','WinDivert.dll','winws2.exe') | Get-AuthenticodeSignature | Select-Object Path,Status)
    }
    [IO.File]::WriteAllText($manifest, ($result | ConvertTo-Json -Depth 8), [Text.UTF8Encoding]::new($false))
    Write-Output "PASS read-only preflight; local manifest and private backups: $output"
} catch {
    [IO.File]::WriteAllText((Join-Path $output 'preflight-error.txt'), $_.Exception.Message, [Text.UTF8Encoding]::new($false))
    throw
}
