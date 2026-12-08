# Mede o WacOSShell que está rodando, só lendo contadores: CPU (% de um núcleo), GPU 3D e memória privada.
# Uso: ferramentas\medir-parado.ps1 -Segundos 30 [-ProcId <pid>]
param([int]$Segundos = 30, [int]$ProcId = 0)
$p = if ($ProcId) { Get-Process -Id $ProcId } else { Get-Process WacOSShell | Sort-Object WorkingSet64 -Descending | Select-Object -First 1 }
$cpu0 = $p.TotalProcessorTime.TotalMilliseconds
$gpuPath = "\GPU Engine(pid_$($p.Id)_*engtype_3D)\Utilization Percentage"
$g = Get-Counter -Counter $gpuPath -SampleInterval 1 -MaxSamples $Segundos -ErrorAction SilentlyContinue
$p.Refresh()
$cpu1 = $p.TotalProcessorTime.TotalMilliseconds
$gpuMed = 0
if ($g) { $gpuMed = ($g | ForEach-Object { ($_.CounterSamples | Measure-Object CookedValue -Sum).Sum } | Measure-Object -Average).Average }
"pid {0}: CPU {1:N2}% de um núcleo em {2}s; GPU 3D média {3:N2}%; privada {4} MB; threads {5}" -f $p.Id, (($cpu1-$cpu0)/($Segundos*10)), $Segundos, $gpuMed, [int]($p.PrivateMemorySize64/1MB), $p.Threads.Count
