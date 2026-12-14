# Embedded in the desktop binary. All input is JSON data, never script text.
$ErrorActionPreference = 'Stop'
$WarningPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$plan = ConvertFrom-Json -InputObject $env:ZAPRET2_DNS_PLAN

function Get-PrimaryAdapter {
    $metrics = @{}
    Get-NetIPInterface -AddressFamily IPv4 -ConnectionState Connected | ForEach-Object {
        $metrics[$_.InterfaceIndex] = $_.InterfaceMetric
    }
    $route = Get-NetRoute -DestinationPrefix '0.0.0.0/0' |
        Where-Object { $metrics.ContainsKey($_.InterfaceIndex) } |
        Sort-Object { $_.RouteMetric + $metrics[$_.InterfaceIndex] } | Select-Object -First 1
    if (!$route) { throw 'No active IPv4 route' }
    Get-NetAdapter -IncludeHidden -InterfaceIndex $route.InterfaceIndex
}

function Get-AdapterState($adapter) {
    $current = Get-NetAdapter -IncludeHidden -InterfaceIndex $adapter.InterfaceIndex
    if ($current.InterfaceGuid -ne $adapter.InterfaceGuid) { throw 'Network adapter changed' }
    $key = 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\' + $current.InterfaceGuid
    $manual = (Get-ItemProperty -LiteralPath $key).NameServer
    $ipv4 = Get-DnsClientServerAddress -InterfaceIndex $current.InterfaceIndex -AddressFamily IPv4
    [PSCustomObject]@{
        automatic = [string]::IsNullOrWhiteSpace($manual)
        servers = @($ipv4.ServerAddresses | Where-Object { $_ })
        inputObject = $ipv4
    }
}

function Set-AdapterState($current, $target) {
    # Restrict both reset and static writes to the IPv4 CIM instance.
    if ($target.automatic) {
        Set-DnsClientServerAddress -InputObject $current.inputObject -ResetServerAddresses
    } else {
        if (!$target.servers.Count) { throw 'Missing static DNS addresses' }
        Set-DnsClientServerAddress -InputObject $current.inputObject -ServerAddresses $target.servers
    }
}

function Test-AdapterState($current, $expected) {
    ($current.automatic -eq $expected.automatic) -and
        ($expected.automatic -or (($current.servers -join ',') -eq ($expected.servers -join ',')))
}

function Get-ManagedRule {
    $rules = @(Get-DnsClientNrptRule | Where-Object { $_.Comment -eq 'Zapret2_SplitDNS' })
    if ($rules.Count -gt 1) { throw 'Multiple Zapret2 Split DNS rules found' }
    if (!$rules.Count) { return $null }
    $rule = $rules[0]
    [PSCustomObject]@{
        id = $rule.Name
        namespaces = @($rule.Namespace | Sort-Object -Unique)
        servers = @(($rule.NameServers -join ',') -split '[,;]' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    }
}

function Test-ManagedRule($current, $expected) {
    if (!$current -or !$expected) { return (!$current -and !$expected) }
    (($current.servers -join ',') -eq ($expected.servers -join ',')) -and
        (($current.namespaces -join ',') -eq ($expected.namespaces -join ','))
}

function Set-ManagedRule($current, $target) {
    if (!$target) {
        if ($current) { Remove-DnsClientNrptRule -Name $current.id -Force }
    } elseif ($current) {
        Set-DnsClientNrptRule -Name $current.id -Namespace $target.namespaces -NameServers $target.servers
    } else {
        Add-DnsClientNrptRule -Namespace $target.namespaces -NameServers $target.servers -Comment 'Zapret2_SplitDNS'
    }
}

function Write-DnsSnapshot($adapter, $state, $rule) {
    $result = [PSCustomObject]@{
        adapter = $adapter.Name
        automatic = $state.automatic
        servers = @($state.servers)
        split = [bool]$rule
        split_servers = @($rule.servers | Where-Object { $_ })
    }
    [Console]::WriteLine((ConvertTo-Json -InputObject $result -Compress -Depth 4))
    [Console]::Out.Flush()
}

$adapter = Get-PrimaryAdapter
$before = Get-AdapterState $adapter
$previousRule = Get-ManagedRule
if ($plan.action -eq 'read') {
    Write-DnsSnapshot $adapter $before $previousRule
    return
}
if ($plan.action -notin @('full', 'split', 'domains')) { throw 'Invalid DNS action' }
$target = $before
$targetRule = $null
if ($plan.action -eq 'full') {
    $target = [PSCustomObject]@{ automatic = !$plan.servers.Count; servers = $plan.servers }
} elseif ($plan.action -eq 'domains') {
    # A domain edit must never activate an inactive rule or change its servers.
    if ($previousRule) {
        $targetRule = [PSCustomObject]@{ servers = $previousRule.servers; namespaces = @($plan.namespaces | Sort-Object -Unique) }
    }
} elseif ($plan.servers.Count) {
    $targetRule = [PSCustomObject]@{ servers = $plan.servers; namespaces = @($plan.namespaces | Sort-Object -Unique) }
}
$adapterTouched = $false
$ruleTouched = $false
try {
    if (!(Test-AdapterState $before $target)) {
        if (!$before.automatic -and !$before.servers.Count) { throw 'Cannot snapshot static DNS' }
        $adapterTouched = $true
        Set-AdapterState $before $target
    }
    if (!(Test-ManagedRule $previousRule $targetRule)) {
        $ruleTouched = $true
        Set-ManagedRule $previousRule $targetRule
    }
    $actual = Get-AdapterState $adapter
    $actualRule = Get-ManagedRule
    if ((Get-PrimaryAdapter).InterfaceGuid -ne $adapter.InterfaceGuid -or
        !(Test-AdapterState $actual $target) -or !(Test-ManagedRule $actualRule $targetRule)) {
        throw 'Windows did not confirm the DNS configuration'
    }
    Write-DnsSnapshot $adapter $actual $actualRule
    # EOF (including an exiting GUI) or a failed settings write triggers rollback.
    if ([Console]::ReadLine() -ne 'commit') { throw 'DNS settings were not committed' }
} catch {
    $reason = $_.Exception.Message
    $failed = @()
    if ($ruleTouched) {
        try {
            $now = Get-ManagedRule
            if (!(Test-ManagedRule $now $previousRule)) {
                if (!(Test-ManagedRule $now $targetRule)) { throw 'Rule changed externally' }
                Set-ManagedRule $now $previousRule
                if (!(Test-ManagedRule (Get-ManagedRule) $previousRule)) { throw 'Rule restore failed' }
            }
        } catch { $failed += 'NRPT' }
    }
    if ($adapterTouched) {
        try {
            $now = Get-AdapterState $adapter
            if (!(Test-AdapterState $now $before)) {
                if (!(Test-AdapterState $now $target)) { throw 'Adapter changed externally' }
                Set-AdapterState $now $before
                if (!(Test-AdapterState (Get-AdapterState $adapter) $before)) { throw 'Adapter restore failed' }
            }
        } catch { $failed += 'IPv4' }
    }
    if ($failed.Count) { [Console]::Error.WriteLine('RESTORE_FAILED ' + ($failed -join ', ')) }
    elseif ($adapterTouched -or $ruleTouched) { [Console]::Error.WriteLine('RESTORED') }
    [Console]::Error.WriteLine($reason)
    exit 1
}
