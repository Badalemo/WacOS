# Componente AirDrop do WacOS: copia os programas do NekoDrop 3.1.4 (GPL-2.0, sem modificação) para bin\airdrop\.
# O WacOS só conversa com eles pelo pipe e pelo stdio; ficam como programas separados, com os avisos e o link do
# código-fonte. Não baixa nada: -Fonte é a pasta de um NekoDrop 3.1.4 instalado (C:\Program Files\nekodrop) ou o
# stage extraído do nekodrop-3.1.4-setup.exe.
#   powershell -File tools\airdrop-componente.ps1 -Fonte "C:\Program Files\nekodrop" -Destino rust-teste\dist\WacOS-Unica\bin
param(
    [Parameter(Mandatory)] [string]$Fonte,
    [Parameter(Mandatory)] [string]$Destino,
    [switch]$IgnorarVersao
)
$ErrorActionPreference = 'Stop'

$Tag = 'v3.1.4'
$Commit = '38d227a80210cd1ff722b9096a72527ce42d2dd8'
$Setup = 'nekodrop-3.1.4-setup.exe (77584800 bytes, sha256 063cf4bf016d06003335f5991aeed0355efd20b99e8b6d796f0cf3941cdf1d3b)'
$Codigo = "https://github.com/zheznanohana/nekodrop/tree/$Tag"

$Fonte = (Resolve-Path -LiteralPath $Fonte).Path
foreach ($obrig in 'nekodrop-service-rs.exe', 'nekodrop-airdrop.exe', 'radio', 'awdl', 'driver\winawdl_regproxy.inf') {
    if (-not (Test-Path -LiteralPath (Join-Path $Fonte $obrig))) { throw "falta $obrig em $Fonte (precisa do NekoDrop 3.1.4)" }
}
# a versão do serviço (FileVersion) tem de ser a fixada, senão o pipe e os comandos podem ter mudado
$fv = (Get-Item -LiteralPath (Join-Path $Fonte 'nekodrop-airdrop.exe')).VersionInfo.ProductVersion
if (-not $IgnorarVersao -and $fv -and $fv -notmatch '^3\.1\.4(\D|$)') {
    throw "NekoDrop $fv em $Fonte; o componente está fixado em 3.1.4 (use -IgnorarVersao por sua conta)"
}

$alvo = Join-Path $Destino 'airdrop'
if (Test-Path -LiteralPath $alvo) { Remove-Item -LiteralPath $alvo -Recurse -Force }
New-Item -ItemType Directory -Force $alvo | Out-Null

# só o que o serviço e o motor usam: nada do cliente C#, da extensão do Explorer nem dos outros protocolos
$arquivos = 'nekodrop-service-rs.exe', 'nekodrop-airdrop.exe', 'setup-tap.ps1', 'tap-windows.exe'
$pastas = 'radio', 'awdl', 'driver', 'licenses'
foreach ($a in $arquivos) {
    $p = Join-Path $Fonte $a
    if (Test-Path -LiteralPath $p) { Copy-Item -LiteralPath $p $alvo -Force }
    else { Write-Warning "sem $a (opcional)" }
}
foreach ($d in $pastas) {
    $p = Join-Path $Fonte $d
    if (Test-Path -LiteralPath $p) { Copy-Item -LiteralPath $p $alvo -Recurse -Force }
    else { Write-Warning "sem a pasta $d" }
}
# o signtool do shell\ assina o driver quando o Set-AuthenticodeSignature falha
$sh = Join-Path $Fonte 'shell'
if (Test-Path -LiteralPath $sh) {
    New-Item -ItemType Directory -Force (Join-Path $alvo 'shell') | Out-Null
    Get-ChildItem -LiteralPath $sh -File | Where-Object { $_.Extension -in '.exe', '.dll' } |
        Copy-Item -Destination (Join-Path $alvo 'shell') -Force
}
# o instalador do serviço (roda elevado pelo Ajustes)
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'airdrop-servico.ps1') $alvo -Force
$lic = Join-Path $Fonte 'LICENSE'
if (Test-Path -LiteralPath $lic) { Copy-Item -LiteralPath $lic (Join-Path $alvo 'licenses\nekodrop-GPL-2.0.txt') -Force }

$avisos = @"
WacOS AirDrop component
=======================

The programs in this folder are not part of WacOS. They are unmodified copies of
NekoDrop $Tag by zheznanohana and contributors, distributed under their own
licenses. WacOS runs them as separate programs and talks to them only through a
named pipe and standard input/output.

Source code (complete corresponding source for these binaries):
  $Codigo
  commit $Commit
Taken from the release asset $Setup.

Licenses (full texts in the licenses folder):
  NekoDrop (service, radio programs, AirDrop engine)  GPL-2.0-only
  awdld                                               GPL-3.0
  devourer, ForbiddenItlwm                            GPL-2.0
  winawdl, AirDrop engine core                        MIT
  mt76 / mt7925 connac3                               BSD-3-Clause
  wintun                                              see wintun.txt
  Wi-Fi firmware                                      see the firmware license files

These programs come with NO WARRANTY, to the extent permitted by law. You may
redistribute and modify them under the terms of their licenses.
"@
Set-Content -Encoding utf8 (Join-Path $alvo 'THIRD-PARTY-NOTICES.txt') $avisos

# versão fixada e o sha256 de cada arquivo, para o Ajustes e o instalador conferirem
$linhas = @("nekodrop $Tag", "commit $Commit", "source $Codigo")
Get-ChildItem -LiteralPath $alvo -Recurse -File | Where-Object { $_.Name -ne 'airdrop-versao.txt' } | Sort-Object FullName | ForEach-Object {
    $rel = $_.FullName.Substring($alvo.Length + 1)
    $linhas += "$((Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash.ToLower())  $rel"
}
Set-Content -Encoding utf8 (Join-Path $alvo 'airdrop-versao.txt') $linhas
$mb = [math]::Round(((Get-ChildItem -LiteralPath $alvo -Recurse -File | Measure-Object Length -Sum).Sum) / 1MB, 1)
Write-Host "componente AirDrop: $alvo ($mb MB, NekoDrop $Tag)"
