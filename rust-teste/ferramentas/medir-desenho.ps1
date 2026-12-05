# Custo de desenhar cada painel do Shell, pelo modo foto (sem janela, sem tocar no Shell que está rodando):
# WacOSShell --foto=<png> --painel=<p> --medir=N desenha a cena mais N vezes e grava min/mediana/p95 em <png>.medir.txt.
# O modo foto desenha no D2D por software: os números servem para comparar antes e depois, não são o tempo da GPU.
# Os processos sobem pelo WMI (Win32_Process.Create), como pede o BRIEFING.
param(
    [Parameter(Mandatory)] [string]$Exe,
    [string]$Saida = "$env:TEMP\wacos-medir",
    [int]$N = 30,
    [string[]]$Temas = @('golden', 'sequoia'),
    [string[]]$Paineis = @('', 'central', 'spotlight', 'launchpad', 'missioncontrol', 'notificacoes', 'ilha:ilha:aberta', 'menu', 'siri')
)
New-Item -ItemType Directory -Force $Saida | Out-Null
$linhas = @()
foreach ($t in $Temas) {
    foreach ($p in $Paineis) {
        $nome = if ($p) { $p -replace '[:]', '-' } else { 'base' }
        $png = Join-Path $Saida "$t-$nome.png"
        Remove-Item "$png.medir.txt" -ErrorAction SilentlyContinue
        $cmd = "`"$Exe`" --foto=`"$png`" --tema=$t --medir=$N"
        if ($p) { $cmd += " --painel=$p" }
        $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = $cmd }
        $procId = $r.ProcessId
        $t0 = Get-Date
        while ((Get-Process -Id $procId -ErrorAction SilentlyContinue) -and ((Get-Date) - $t0).TotalSeconds -lt 120) { Start-Sleep -Milliseconds 200 }
        $ms = [int]((Get-Date) - $t0).TotalMilliseconds
        $m = if (Test-Path "$png.medir.txt") { (Get-Content "$png.medir.txt" -Raw).Trim() } else { "$p`t(sem resultado)" }
        $linhas += "$t`t$m`tprocesso inteiro $ms ms"
    }
}
$linhas | Set-Content -Encoding utf8 (Join-Path $Saida 'resultado.tsv')
$linhas
