param([Parameter(Mandatory)][string]$Exe,[Parameter(Mandatory)][string]$Profile,[ValidateSet('visible','hidden')][string]$State='hidden',[Parameter(Mandatory)][string]$Output)
$ErrorActionPreference='Stop'
$exePath=(Resolve-Path -LiteralPath $Exe).Path
$profilePath=(Resolve-Path -LiteralPath $Profile).Path
$outPath=[IO.Path]::GetFullPath($Output)
$arguments=@('--profile',('"'+$profilePath+'"'),'--no-import','--exit-after','36')
if($State -eq 'hidden'){$arguments+=@('--hide-after','3')}
$app=Start-Process -FilePath $exePath -ArgumentList $arguments -PassThru -WindowStyle Hidden -RedirectStandardOutput ($outPath+'.stdout.log') -RedirectStandardError ($outPath+'.stderr.log')
Start-Sleep -Seconds 7
$samples=@();$previousCpu=$null;$previousTime=$null
for($i=0;$i -lt 5;$i++){
    $app.Refresh();if($app.HasExited){throw 'Measured app exited early'}
    $perf=Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess = $($app.Id)"
    $now=Get-Date;$cpuTime=$app.TotalProcessorTime.TotalSeconds;$cpu=$null
    if($null -ne $previousCpu){$cpu=[math]::Round(100*($cpuTime-$previousCpu)/($now-$previousTime).TotalSeconds/[Environment]::ProcessorCount,4)}
    $children=@(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($app.Id)")
    $samples+=[pscustomobject]@{Time=$now.ToString('o');PrivateWorkingSetMiB=[math]::Round($perf.WorkingSetPrivate/1MB,2);PrivateCommitMiB=[math]::Round($app.PrivateMemorySize64/1MB,2);TotalWorkingSetMiB=[math]::Round($app.WorkingSet64/1MB,2);CpuPercent=$cpu;Processes=1+$children.Count}
    $previousCpu=$cpuTime;$previousTime=$now
    if($i -lt 4){Start-Sleep -Seconds 4}
}
if(!$app.WaitForExit(20000)){throw 'Measured app did not exit on its deadline'}
$result=[pscustomobject]@{Exe=$exePath;Profile=$profilePath;State=$State;Sha256=(Get-FileHash -LiteralPath $exePath).Hash;Samples=$samples;ExitCode=$app.ExitCode}
$result|ConvertTo-Json -Depth 5|Set-Content -LiteralPath $outPath -Encoding utf8
$result|ConvertTo-Json -Depth 5
