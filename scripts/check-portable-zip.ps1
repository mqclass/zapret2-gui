# Inert package fixtures only. Never starts the GUI, installer or engine.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.IO.Compression
$root = Join-Path ([IO.Path]::GetTempPath()) ('z2-portable-check-' + [guid]::NewGuid().ToString('N'))
$package = Join-Path $root 'package with spaces'
$builder = Join-Path $PSScriptRoot 'build_portable_zip.ps1'
$null = New-Item -ItemType Directory -Path $package
$passed = 0
function Reject-Zip([string]$Source, [string]$Output, [string]$Message) {
    $caught = $false
    try { & $builder -PackageDir $Source -OutputZip $Output | Out-Null }
    catch {
        if ($_.Exception.Message -notmatch $Message) { throw }
        $caught = $true
    }
    if (!$caught) { throw "Accepted invalid package/output: $Output" }
    $script:passed++
}
try {
    $contents = @{}
    $unicode = 'nested/' + [string][char]0x0422 + 'est.bin'
    foreach ($name in 'zapret2.exe','zapret2-svc.exe','zapret2-logon.exe','bin/winws2.exe','bin/WinDivert64.sys','strategies/zapret-lib.lua','LICENSE','.hidden.txt',$unicode) {
        $file = Join-Path $package $name
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file))
        [IO.File]::WriteAllText($file,"MZ-fixture:$name",[Text.UTF8Encoding]::new($false))
        $contents[$name] = (Get-FileHash -LiteralPath $file).Hash
    }
    [IO.File]::SetAttributes((Join-Path $package '.hidden.txt'),[IO.FileAttributes]::Hidden)
    [void][IO.Directory]::CreateDirectory((Join-Path $package 'empty'))
    $zip = Join-Path $root 'portable.zip'
    & $builder -PackageDir $package -OutputZip $zip | Out-Null
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        if ($archive.Entries.Count -ne ($contents.Count+1)) { throw 'Wrong ZIP entry count' }
        foreach ($entry in $archive.Entries) {
            if ($entry.FullName.Contains('\')) { throw 'Non-standard ZIP path separator' }
            if ($entry.FullName -ceq 'empty/') { continue }
            if (!$contents.ContainsKey($entry.FullName)) { throw "Unexpected entry: $($entry.FullName)" }
            $stream = $entry.Open()
            try { $actual = (Get-FileHash -InputStream $stream).Hash } finally { $stream.Dispose() }
            if ($actual -cne $contents[$entry.FullName]) { throw "Wrong entry bytes: $($entry.FullName)" }
        }
        if (!$archive.GetEntry('empty/')) { throw 'Empty directory omitted' }
    } finally { $archive.Dispose() }
    $digest = (Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant()
    if ((Get-Content -LiteralPath "$zip.sha256" -Raw).Trim() -cne "$digest  portable.zip") { throw 'Invalid checksum sidecar' }
    $passed++

    $checksum = [IO.File]::ReadAllBytes("$zip.sha256")
    Reject-Zip $package $zip 'already exists'
    if ((Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant() -cne $digest `
        -or [Convert]::ToBase64String([IO.File]::ReadAllBytes("$zip.sha256")) -cne [Convert]::ToBase64String($checksum)) { throw 'Existing outputs changed' }

    $onlyChecksum = Join-Path $root 'checksum-only.zip'
    [IO.File]::WriteAllText("$onlyChecksum.sha256",'keep')
    Reject-Zip $package $onlyChecksum 'already exists'
    if ((Test-Path -LiteralPath $onlyChecksum) -or [IO.File]::ReadAllText("$onlyChecksum.sha256") -cne 'keep') { throw 'Existing checksum changed' }
    Reject-Zip $package (Join-Path $package 'self.zip') 'outside the staged package'
    Reject-Zip $package (Join-Path $root 'wrong.ext') 'must end in .zip'

    $empty = Join-Path $root 'incomplete'
    [void][IO.Directory]::CreateDirectory($empty)
    Reject-Zip $empty (Join-Path $root 'incomplete.zip') 'Incomplete package'

    $outside = Join-Path $root 'outside'
    [void][IO.Directory]::CreateDirectory($outside)
    [IO.File]::WriteAllText((Join-Path $outside 'personal.txt'),'leave alone')
    $link = Join-Path $package 'linked'
    $null = New-Item -ItemType Junction -Path $link -Value $outside
    try { Reject-Zip $package (Join-Path $root 'linked.zip') 'reparse point' }
    finally { [IO.Directory]::Delete($link) }
    $link = Join-Path $root 'linked-root'
    $null = New-Item -ItemType Junction -Path $link -Value $package
    try { Reject-Zip $link (Join-Path $root 'linked-root.zip') 'Unsafe package directory' }
    finally { [IO.Directory]::Delete($link) }
    if ([IO.File]::ReadAllText((Join-Path $outside 'personal.txt')) -cne 'leave alone') { throw 'Link target changed' }
    if (Get-ChildItem -LiteralPath $root -Recurse -Filter '*.tmp') { throw 'Temporary archive left behind' }
    Write-Output "PASS $passed portable ZIP checks (paths, bytes, hidden/Unicode files, empty directories, checksum, no overwrite, no links)"
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
