# Run in a separate elevated PowerShell after the test runner exits. Read-only:
# never starts or stops processes, edits files or changes network settings.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Preflight,
    [Parameter(Mandatory = $true)][int]$RunnerPid,
    [ValidateRange(5, 120)][int]$ObserveSeconds = 10
)
$ErrorActionPreference = 'Stop'
$before = Get-Content -LiteralPath $Preflight -Raw -Encoding UTF8 | ConvertFrom-Json
if (!$before.app_dir -or !$before.app_version -or $before.supervisor.state -ne 'running' -or
    !$before.supervisor.active_strategy -or $before.supervisor.active_custom_args -or !$before.supervisor.binary_path) {
    throw 'Expected a preflight taken while a saved profile was running.'
}
if ($RunnerPid -le 0 -or (Get-Process -Id $RunnerPid -ErrorAction SilentlyContinue)) {
    throw 'Verify only after the test runner has exited.'
}
function Read-RunningProfile {
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'zapret2-svc', [IO.Pipes.PipeDirection]::InOut, [IO.Pipes.PipeOptions]::Asynchronous)
    try {
        $pipe.Connect(3000)
        $writer = [IO.StreamWriter]::new($pipe, [Text.UTF8Encoding]::new($false), 1024, $true)
        $writer.AutoFlush = $true
        $writer.WriteLine('{"cmd":"hello","version":2}')
        $read = ([IO.StreamReader]::new($pipe)).ReadLineAsync()
        if (!$read.Wait(5000)) { throw 'Service handshake timed out.' }
        $hello = $read.Result | ConvertFrom-Json
    } finally { $pipe.Dispose() }
    $status = $hello.status
    if ($hello.type -ne 'welcome' -or $hello.version -ne 2 -or $hello.app_version -ne $before.app_version -or
        $status.state -ne 'running' -or $status.pid -le 0 -or $status.active_custom_args -or
        $status.active_strategy -cne $before.supervisor.active_strategy -or $status.binary_path -ne $before.supervisor.binary_path -or
        $status.capture_state -in @('unknown','exited')) { throw 'Original profile or service not confirmed.' }
    $processes = @(Get-CimInstance Win32_Process -Filter "Name='zapret2.exe' OR Name='zapret2-svc.exe' OR Name='winws.exe' OR Name='winws2.exe' OR Name='winws2-split.exe'")
    $gui = @($processes | Where-Object ExecutablePath -eq (Join-Path $before.app_dir 'zapret2.exe'))
    $svc = @($processes | Where-Object ExecutablePath -eq (Join-Path $before.app_dir 'zapret2-svc.exe'))
    $engine = @($processes | Where-Object ProcessId -eq $status.pid)
    if ($processes.Count -ne 3 -or $gui.Count -ne 1 -or $svc.Count -ne 1 -or $engine.Count -ne 1 -or
        $engine[0].ExecutablePath -ne $status.binary_path -or $engine[0].ParentProcessId -ne $svc[0].ProcessId) {
        throw 'Original process paths, service or engine PID not confirmed.'
    }
    [PSCustomObject]@{
        gui = $gui[0].ProcessId; service = $svc[0].ProcessId; engine = $status.pid
        started = $engine[0].CreationDate; uptime = $status.uptime_secs; capture = $status.capture_state
    }
}
$first = Read-RunningProfile
Start-Sleep -Seconds $ObserveSeconds
$last = Read-RunningProfile
if ($first.gui -ne $last.gui -or $first.service -ne $last.service -or $first.engine -ne $last.engine -or
    $first.started -ne $last.started -or $last.uptime -le $first.uptime) { throw 'Restored processes were not stable.' }
if ($last.capture -and $last.capture -ne 'ready') { throw 'Capture has not been confirmed by the service.' }
if ((Get-FileHash -LiteralPath "$env:windir\System32\drivers\etc\hosts").Hash -ne $before.hosts_sha256) { throw 'Hosts file changed.' }
$last
