# These functions shadow the Windows cmdlets in a child process. The fixture
# has no adapter, registry or policy access and only uses documentation IPs.
$script:adapter = [PSCustomObject]@{ InterfaceIndex = 1; InterfaceGuid = 'test'; Name = 'Test :: adapter' }
$script:manual = '192.0.2.1,192.0.2.2'
$script:rule = $null
$script:primaryReads = 0
$script:writes = 0
$script:other = [PSCustomObject]@{ Comment = 'Other'; Name = 'other' }
function Get-NetIPInterface { $script:adapter }
function Get-NetRoute { $script:adapter }
function Get-NetAdapter {
    $script:primaryReads++
    if ($script:primaryReads -eq 4 -and $plan.fault -eq 'route') {
        return [PSCustomObject]@{ InterfaceGuid = 'wifi' }
    }
    $script:adapter
}
function Get-ItemProperty { [PSCustomObject]@{ NameServer = $script:manual } }
function Get-DnsClientServerAddress {
    [PSCustomObject]@{ AddressFamily = 2; ServerAddresses = @($script:manual -split ',') }
}
function Set-DnsClientServerAddress($InputObject, [switch]$ResetServerAddresses, $ServerAddresses) {
    if ($InputObject.AddressFamily -ne 2) { throw 'Wrong address family' }
    $script:writes++
    $script:manual = if ($ResetServerAddresses) { '' } else { $ServerAddresses -join ',' }
}
function Get-DnsClientNrptRule {
    $script:other
    if ($script:rule) { $script:rule }
}
function Add-DnsClientNrptRule($Namespace, $NameServers, $Comment) {
    $script:rule = [PSCustomObject]@{ Name = 'own'; Namespace = $Namespace; NameServers = $NameServers; Comment = $Comment }
}
function Set-DnsClientNrptRule($Name, $Namespace, $NameServers) {
    if ($Name -ne 'own') { throw 'Unexpected rule' }
    $script:rule.Namespace = $Namespace
    $script:rule.NameServers = $NameServers
}
function Remove-DnsClientNrptRule($Name, [switch]$Force) {
    if ($Name -ne 'own') { throw 'Unexpected rule' }
    if ($plan.fault -eq 'outside') { $script:manual = '192.0.2.99'; throw 'External change' }
    if ($plan.fault -eq 'remove') { throw 'Remove failed' }
    $script:rule = $null
}
if ($plan.oldRule) { Add-DnsClientNrptRule @('old.test','.old.test') @('192.0.2.6') 'Zapret2_SplitDNS' }
if ($plan.dhcp) { $script:manual = '' }
