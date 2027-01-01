# Offline WinDivert helper calls only. No WinDivertOpen, service or driver.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Library,
    [Parameter(Mandatory = $true)][string]$FilterFile
)
$ErrorActionPreference = 'Stop'
$dll = (Resolve-Path -LiteralPath $Library).Path
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $dll).Hash.ToLowerInvariant()
if ($hash -ne '16abd6a029e65557c6a309bea7b13bf81fff4e193567582e1cddbf6719f323e0') {
    throw 'Unverified WinDivert helper DLL; refusing to load'
}
$disabled = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $FilterFile).Path)
$guard = 'false and (ip.DstAddr >= 128.116.0.0 and ip.DstAddr <= 128.116.127.255)'
if ([regex]::Matches($disabled, [regex]::Escape($guard)).Count -ne 1) {
    throw 'Expected exactly one disabled Roblox destination guard'
}
# Enable ONLY this in-memory string for helper evaluation, never for an engine.
$candidate = $disabled.Replace($guard, $guard.Substring('false and '.Length))
$escaped = $dll.Replace('"', '""')
Add-Type -Namespace RobloxLab -Name Native -MemberDefinition @"
    [System.Runtime.InteropServices.DllImport(@"$escaped", CharSet = System.Runtime.InteropServices.CharSet.Ansi, ExactSpelling = true)]
    [return: System.Runtime.InteropServices.MarshalAs(System.Runtime.InteropServices.UnmanagedType.Bool)]
    public static extern bool WinDivertHelperCompileFilter(string filter, int layer, System.IntPtr obj, uint objLen, out System.IntPtr error, out uint pos);

    [System.Runtime.InteropServices.DllImport(@"$escaped", CharSet = System.Runtime.InteropServices.CharSet.Ansi, ExactSpelling = true)]
    [return: System.Runtime.InteropServices.MarshalAs(System.Runtime.InteropServices.UnmanagedType.Bool)]
    public static extern bool WinDivertHelperEvalFilter(string filter, byte[] packet, uint length, System.IntPtr address);
"@
foreach ($filter in @($disabled, $candidate)) {
    $errorPtr = [IntPtr]::Zero
    $position = [uint32]0
    if (![RobloxLab.Native]::WinDivertHelperCompileFilter($filter, 0, [IntPtr]::Zero, 0, [ref]$errorPtr, [ref]$position)) {
        throw "Invalid WinDivert filter at ${position}: $([Runtime.InteropServices.Marshal]::PtrToStringAnsi($errorPtr))"
    }
}

function Test-Packet([string]$Destination, [int]$Port, [bool]$Outbound, [bool]$Expected, [byte]$Protocol = 17, [byte]$ExtraFlags = 0) {
    # Synthetic IPv4 + UDP/TCP headers. Nothing is sent to a socket.
    $length = if ($Protocol -eq 6) { 40 } else { 28 }
    $packet = New-Object byte[] $length
    $packet[0] = 0x45
    $packet[3] = [byte]$length
    $packet[8] = 64
    $packet[9] = $Protocol
    [Net.IPAddress]::Parse('192.0.2.1').GetAddressBytes().CopyTo($packet, 12)
    [Net.IPAddress]::Parse($Destination).GetAddressBytes().CopyTo($packet, 16)
    $packet[20] = 195; $packet[21] = 80 # source port 50000
    $packet[22] = [byte]($Port -shr 8); $packet[23] = [byte]($Port -band 255)
    if ($Protocol -eq 6) { $packet[32] = 0x50; $packet[33] = 0x02 } else { $packet[25] = 8 }
    # WinDivert 2.x WINDIVERT_ADDRESS is 80 bytes: timestamp (8), then
    # layer/event (2) and flags. Outbound is bit 1 of the flags byte.
    $address = [Runtime.InteropServices.Marshal]::AllocHGlobal(80)
    try {
        $bytes = New-Object byte[] 80
        $bytes[10] = $ExtraFlags
        if ($Outbound) { $bytes[10] = $bytes[10] -bor 2 }
        [Runtime.InteropServices.Marshal]::Copy($bytes, 0, $address, 80)
        $actual = [RobloxLab.Native]::WinDivertHelperEvalFilter($candidate, $packet, $packet.Length, $address)
        if ($actual -ne $Expected) { throw "Unexpected match: $Destination port=$Port outbound=$Outbound protocol=$Protocol flags=$ExtraFlags" }
        if ([RobloxLab.Native]::WinDivertHelperEvalFilter($disabled, $packet, $packet.Length, $address)) {
            throw 'Disabled dry-run filter matched a packet'
        }
    } finally {
        [Runtime.InteropServices.Marshal]::FreeHGlobal($address)
    }
}
Test-Packet '128.116.0.0' 49152 $true $true
Test-Packet '128.116.127.255' 65535 $true $true
Test-Packet '128.116.12.34' 55000 $true $true
Test-Packet '128.115.255.255' 55000 $true $false
Test-Packet '128.116.128.0' 55000 $true $false
Test-Packet '1.1.1.1' 55000 $true $false
Test-Packet '128.116.12.34' 49151 $true $false
Test-Packet '128.116.12.34' 443 $true $false
Test-Packet '128.116.12.34' 53 $true $false
Test-Packet '128.116.12.34' 55000 $false $false
Test-Packet '128.116.12.34' 55000 $true $false 6
Test-Packet '128.116.12.34' 55000 $true $false 17 4 # loopback
Test-Packet '128.116.12.34' 55000 $true $false 17 8 # impostor
# An IPv6 game-shaped datagram must not match this explicitly IPv4 recipe.
$packet6 = New-Object byte[] 48
$packet6[0] = 0x60; $packet6[5] = 8; $packet6[6] = 17; $packet6[7] = 64
[Net.IPAddress]::Parse('2001:db8::1').GetAddressBytes().CopyTo($packet6, 8)
[Net.IPAddress]::Parse('2620:135:6000::123').GetAddressBytes().CopyTo($packet6, 24)
$packet6[40] = 195; $packet6[41] = 80; $packet6[42] = 214; $packet6[43] = 216; $packet6[45] = 8
$address6 = [Runtime.InteropServices.Marshal]::AllocHGlobal(80)
try {
    $bytes6 = New-Object byte[] 80
    $bytes6[10] = 18 # outbound + IPv6
    [Runtime.InteropServices.Marshal]::Copy($bytes6, 0, $address6, 80)
    foreach ($filter in @($disabled, $candidate)) {
        if ([RobloxLab.Native]::WinDivertHelperEvalFilter($filter, $packet6, $packet6.Length, $address6)) {
            throw 'IPv4-only Roblox filter matched IPv6'
        }
    }
} finally {
    [Runtime.InteropServices.Marshal]::FreeHGlobal($address6)
}
Write-Output 'WinDivert helper: candidate and disabled filters compiled; 14 synthetic packets checked, no traffic'
