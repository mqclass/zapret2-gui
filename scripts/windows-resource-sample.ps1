# Read-only Windows resource sampling. No app IPC, command lines, URLs or profile names.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$OutputFile,
    [ValidateRange(1,7200)][int]$Seconds=600,
    [ValidateRange(1,60)][int]$Interval=15
)
$ErrorActionPreference='Stop'
if ($Seconds -lt $Interval) { throw 'Duration must include at least one complete interval.' }
$outPath=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputFile)
$gui=@(Get-Process -Name zapret2 -ErrorAction SilentlyContinue)
if ($gui.Count -ne 1) { throw 'Expected one zapret2 GUI.' }
$guiId=$gui[0].Id
$logical=[Environment]::ProcessorCount
$filter="Name LIKE 'zapret2%' OR Name LIKE 'msedgewebview2%' OR Name LIKE 'winws%'"
$initial=$null
$previous=@{}
$previousWindow=$null
$previousTick=0
function Read-Snapshot {
    $rows=@(Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter $filter -OperationTimeoutSec 5)
    $app=$rows | Where-Object IDProcess -eq $guiId
    if (!$app -or ($null -ne $initial -and $initial -ne $app.ElapsedTime)) { throw 'Original GUI closed. Ending observation.' }
    $tree=@{ $guiId='gui' }
    do {
        $count=$tree.Count
        foreach ($item in $rows) {
            $id=[int]$item.IDProcess
            $parent=$tree[[int]$item.CreatingProcessID]
            if (!$parent -or $tree.ContainsKey($id)) { continue }
            $name=$item.Name -replace '#\d+$',''
            if ($name -eq 'msedgewebview2' -and $parent -in 'gui','webview') { $tree[$id]='webview' }
            if ($name -eq 'zapret2-svc' -and $parent -eq 'gui') { $tree[$id]='service' }
            if ($name -in 'winws','winws2','winws2-split' -and $parent -in 'gui','service') { $tree[$id]='engine' }
        }
    } while ($count -ne $tree.Count)
    $data=@{}
    foreach ($item in $rows) {
        $id=[int]$item.IDProcess
        if ($tree.ContainsKey($id)) { $data[$id]=$item }
    }
    $gpu=@{}
    try {
        $engines=Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -OperationTimeoutSec 5
        foreach ($engine in $engines) {
            if ($engine.Name -match '^pid_(\d+)_' -and $tree.ContainsKey([int]$Matches[1])) {
                $key=$tree[[int]$Matches[1]]
                $gpu[$key]=[Math]::Max([double]$gpu[$key],[double]$engine.UtilizationPercentage)
            }
        }
    } catch { $gpu=@{} }
    $window=if ((Get-Process -Id $guiId).MainWindowHandle -eq 0) { 'hidden_or_unknown' } else { 'window' }
    return @{app=$app; tree=$tree; data=$data; gpu=$gpu; window=$window}
}

$stream=[IO.File]::Open($outPath,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
$writer=[IO.StreamWriter]::new($stream,[Text.UTF8Encoding]::new($false))
$clock=[Diagnostics.Stopwatch]::StartNew()
try {
    for ($target=0; $target -le $Seconds; $target+=$Interval) {
        # Fixed sampling grid, independent of the duration of the WMI queries.
        $delay=$target*1000-$clock.ElapsedMilliseconds
        if ($delay -gt 0) { [Threading.Thread]::Sleep([int]$delay) }
        if ($clock.Elapsed.TotalSeconds -ge $target+$Interval) { throw 'Missed sample (sleep or heavy system load).' }
        $sample=Read-Snapshot
        $initial=$sample.app.ElapsedTime
        $tick=[long]$sample.app.Timestamp_Sys100NS
        $elapsed=($tick-$previousTick)/1e7
        foreach ($role in 'gui','service','engine','webview') {
            $ids=@($sample.tree.Keys | Where-Object { $sample.tree[$_] -eq $role })
            $cpu=0L; $written=0L; $privateBytes=0L; $resident=0L; $handles=0L
            $valid=$target -gt 0 -and $ids.Count -gt 0 -and $elapsed -gt 0 -and $previousWindow -eq $sample.window
            $valid=$valid -and $previous[$role] -eq (($ids | Sort-Object) -join ',')
            foreach ($id in $ids) {
                $item=$sample.data[$id]
                $privateBytes+=[long]$item.PrivateBytes
                $resident+=[long]$item.WorkingSetPrivate
                $handles+=[long]$item.HandleCount
                $old=$previous[$id]
                if (!$old -or $old.ElapsedTime -ne $item.ElapsedTime) { $valid=$false; continue }
                $cpu+=[long]$item.PercentProcessorTime-[long]$old.PercentProcessorTime
                $written+=[long]$item.IOWriteBytesPersec-[long]$old.IOWriteBytesPersec
            }
            $sample.data[$role]=(($ids | Sort-Object) -join ',')
            $line=[ordered]@{
                seconds=$target; window=$sample.window; role=$role; processes=$ids.Count; logicalCpus=$logical
                privateBytes=$privateBytes; privateWorkingSet=$resident; handles=$handles
                # Explicit null: Windows PowerShell 5.1 serializes an empty pipeline as {}.
                cpuPct=$(if ($valid -and $cpu -ge 0) { [Math]::Round($cpu/1e7/$elapsed*100/$logical,5) } else { $null })
                writeBytesPerSec=$(if ($valid -and $written -ge 0) { [Math]::Round($written/$elapsed) } else { $null })
                gpuBusiestPct=$sample.gpu[$role]
            }
            $writer.WriteLine(($line | ConvertTo-Json -Compress))
        }
        $writer.Flush()
        $previous=$sample.data
        $previousWindow=$sample.window
        $previousTick=$tick
    }
    Write-Output "Resource samples saved: $outPath"
} finally { $writer.Dispose() }
