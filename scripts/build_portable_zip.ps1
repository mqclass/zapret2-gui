# Archive the staged package with ZIP-standard '/' paths on both PS 5.1 and 7.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PackageDir,
    [Parameter(Mandatory)][string]$OutputZip
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.IO.Compression
$package = (Get-Item -LiteralPath $PackageDir -Force).FullName
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputZip)
if ([IO.Path]::GetExtension($output) -ine '.zip') { throw 'Portable output must end in .zip' }
$prefix = $package.TrimEnd('\','/') + [IO.Path]::DirectorySeparatorChar
if ($output.StartsWith($prefix,[StringComparison]::OrdinalIgnoreCase)) { throw 'Portable output must be outside the staged package' }
if ((Test-Path -LiteralPath $output) -or (Test-Path -LiteralPath "$output.sha256")) { throw 'Portable output already exists' }

# Do not follow links outside the staging directory or package their targets.
$entries = [Collections.Generic.List[object]]::new()
$pending = [Collections.Generic.Stack[string]]::new()
$pending.Push($package)
$bytes = 0L
while ($pending.Count) {
    $dir = Get-Item -LiteralPath $pending.Pop() -Force
    if (!$dir.PSIsContainer -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Unsafe package directory: $($dir.FullName)" }
    $children = @(Get-ChildItem -LiteralPath $dir.FullName -Force)
    if (!$children.Count -and $dir.FullName -ne $package) {
        $entries.Add(@{ Name = $dir.FullName.Substring($prefix.Length).Replace('\','/') + '/'; File = $null })
    }
    foreach ($item in $children) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Package contains a reparse point: $($item.FullName)" }
        if ($item.PSIsContainer) { $pending.Push($item.FullName); continue }
        $entries.Add(@{ Name = $item.FullName.Substring($prefix.Length).Replace('\','/'); File = $item.FullName })
        $bytes += $item.Length
    }
    if (($entries.Count + $pending.Count) -gt 16384 -or $bytes -gt 2GB) { throw 'Portable package exceeds updater limits' }
}
foreach ($required in 'zapret2.exe','zapret2-svc.exe','zapret2-logon.exe','bin/winws2.exe','bin/WinDivert64.sys','strategies/zapret-lib.lua','LICENSE') {
    if (!($entries | Where-Object { $_.Name -ceq $required -and $_.File })) { throw "Incomplete package: $required" }
}
[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($output))
$temporary = "$output.$([guid]::NewGuid().ToString('N')).tmp"
try {
    $archive = [IO.Compression.ZipFile]::Open($temporary,[IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($item in ($entries | Sort-Object { $_.Name })) {
            $entry = $archive.CreateEntry($item.Name,[IO.Compression.CompressionLevel]::Optimal)
            if (!$item.File) { continue }
            $input = [IO.File]::OpenRead($item.File)
            try {
                $stream = $entry.Open()
                try { $input.CopyTo($stream) } finally { $stream.Dispose() }
            } finally { $input.Dispose() }
        }
    } finally { $archive.Dispose() }
    $hash = (Get-FileHash -LiteralPath $temporary -Algorithm SHA256).Hash.ToLowerInvariant()
    # Move does not replace an output created by a competing build.
    [IO.File]::Move($temporary,$output)
    $stream = [IO.File]::Open("$output.sha256",[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
    try {
        $text = [Text.UTF8Encoding]::new($false).GetBytes("$hash  $([IO.Path]::GetFileName($output))`n")
        $stream.Write($text,0,$text.Length)
    } finally { $stream.Dispose() }
    Write-Output "PASS portable ZIP: $($entries.Count) entries; $hash  $output"
} finally {
    if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary -Force }
}
