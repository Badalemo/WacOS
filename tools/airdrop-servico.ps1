# Serviço do AirDrop do WacOS (roda elevado; o Ajustes e a Central de Controle chamam com runas).
#   instalar: copia o componente (bin\airdrop\, NekoDrop 3.1.4 sem modificação) para "%ProgramFiles%\WacOS AirDrop"
#             (só administradores escrevem lá: o serviço roda como LocalSystem e não pode vir de uma pasta do
#             usuário), confere os sha256, assina e registra o driver de registro com um certificado próprio feito
#             neste PC, prepara o TAP, o firewall e o serviço WacOSAirDrop (manual), com os dados em
#             %ProgramData%\WacOS\AirDrop, separados dos do NekoDrop.
#   iniciar:  para o NekoDropService (se houver) e inicia o WacOSAirDrop; só um dos dois pode ter a placa.
#   parar:    para o WacOSAirDrop (a placa volta para o Wi-Fi).
#   remover:  apaga o serviço, o firewall, os certificados próprios e a pasta do programa. O pacote do driver
#             (não se liga a nenhum dispositivo) e o TAP ficam se o NekoDrop estiver instalado.
param(
    [Parameter(Mandatory)] [ValidateSet('instalar', 'iniciar', 'parar', 'remover')] [string]$Acao,
    [string]$Origem
)
$ErrorActionPreference = 'Stop'
# no Windows PowerShell 5.1 o $PSScriptRoot chega vazio como valor padrão deste param (script avançado)
if (-not $Origem) { $Origem = $PSScriptRoot }

$Servico = 'WacOSAirDrop'
$Neko = 'NekoDropService'
$Programa = Join-Path $env:ProgramFiles 'WacOS AirDrop'
$Dados = Join-Path $env:ProgramData 'WacOS\AirDrop'
$CertSubject = 'CN=WacOS AirDrop driver (signed on this PC)'
$TrustStores = 'Root', 'TrustedPublisher'
$Firewall = 'WacOS AirDrop'
$Exe = Join-Path $Programa 'nekodrop-service-rs.exe'

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw 'precisa rodar como administrador' }

New-Item -ItemType Directory -Force (Join-Path $env:ProgramData 'WacOS') | Out-Null
$log = Join-Path $env:ProgramData 'WacOS\airdrop-servico.log'
Start-Transcript -Path $log -Append | Out-Null

function Passo($o, [scriptblock]$faz) {
    "== $o"
    & $faz
}

function Parar([string]$nome) {
    $s = Get-Service -Name $nome -ErrorAction SilentlyContinue
    if ($s -and $s.Status -ne 'Stopped') {
        "    parando $nome"
        Stop-Service -Name $nome -Force -ErrorAction SilentlyContinue
        try { $s.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(20)) } catch { "    $nome não parou em 20 s" }
    }
}

# A pasta de dados: o serviço carrega plugins de rádio de <ProgramData>\nekodrop\radios e lê o service.json de lá,
# então só SYSTEM e administradores podem escrever (o padrão do ProgramData deixa usuários criarem pastas).
function Travar-Dados {
    New-Item -ItemType Directory -Force $Dados | Out-Null
    $ErrorActionPreference = 'Continue'
    & icacls.exe $Dados /setowner '*S-1-5-32-544' /T /C /Q | Out-Null
    & icacls.exe $Dados /reset /T /C /Q | Out-Null
    & icacls.exe $Dados /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-32-545:(OI)(CI)RX' /C /Q | Out-Null
    if ($LASTEXITCODE) { throw "icacls falhou em $Dados ($LASTEXITCODE)" }
}

function Conferir-Hashes([string]$pasta) {
    $lista = Join-Path $pasta 'airdrop-versao.txt'
    if (-not (Test-Path -LiteralPath $lista)) { throw "falta airdrop-versao.txt em $pasta" }
    $n = 0
    foreach ($l in Get-Content -LiteralPath $lista) {
        if ($l -notmatch '^([0-9a-f]{64})  (.+)$') { continue }
        $f = Join-Path $pasta $Matches[2]
        if (-not (Test-Path -LiteralPath $f)) { throw "falta $($Matches[2])" }
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $f).Hash.ToLower() -ne $Matches[1]) { throw "sha256 não confere: $($Matches[2])" }
        $n++
    }
    if ($n -eq 0) { throw 'airdrop-versao.txt sem hashes' }
    "    $n arquivos conferidos"
}

function Invoke-SignTool([string]$Tool, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $out = @(& $Tool @Arguments 2>&1 | ForEach-Object { "$_" })
    [pscustomobject]@{ Exit = $LASTEXITCODE; Output = ($out -join ' ').Trim() }
}

function Assinar-Driver {
    $driver = Join-Path $Programa 'driver'
    foreach ($store in $TrustStores) {
        Get-ChildItem "Cert:\LocalMachine\$store" | Where-Object { $_.Subject -eq $CertSubject } | Remove-Item
    }
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $CertSubject `
        -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy NonExportable `
        -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(10)
    try {
        $public = Join-Path $driver 'wacos-airdrop-signing.cer'
        Export-Certificate -Cert $cert -FilePath $public | Out-Null
        foreach ($store in $TrustStores) { Import-Certificate -FilePath $public -CertStoreLocation "Cert:\LocalMachine\$store" | Out-Null }
        $signtool = Join-Path $Programa 'shell\signtool.exe'
        $arqs = @('winawdl_regproxy.cat', 'winawdl_regproxy.dll')
        if (Test-Path -LiteralPath (Join-Path $driver 'nekodrop_winusb.cat')) { $arqs += 'nekodrop_winusb.cat' }
        foreach ($a in $arqs) {
            $full = Join-Path $driver $a
            $falha = $null
            try {
                $r = Set-AuthenticodeSignature -FilePath $full -Certificate $cert -HashAlgorithm SHA256 -ErrorAction Stop
                if ($r.Status -ne 'Valid' -or $r.SignerCertificate.Thumbprint -ne $cert.Thumbprint) { $falha = "$($r.Status): $($r.StatusMessage)" }
            } catch { $falha = $_.Exception.Message }
            if ($null -eq $falha) { "    $a assinado"; continue }
            # Windows 11 25H2: o Set-AuthenticodeSignature falha no .cat e no .dll (NekoDrop #73); o signtool assina
            if (-not (Test-Path -LiteralPath $signtool)) { throw "$a não foi assinado: $falha" }
            $st = Invoke-SignTool $signtool @('sign', '/fd', 'SHA256', '/s', 'My', '/sha1', $cert.Thumbprint, $full)
            if ($st.Exit -ne 0) { throw "$a não foi assinado: $falha; signtool $($st.Exit): $($st.Output)" }
            "    $a assinado pelo signtool"
        }
    } finally {
        # sem a chave privada, o certificado não assina mais nada
        Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey
    }
    $pnputil = Join-Path $env:WINDIR 'System32\pnputil.exe'
    $ErrorActionPreference = 'Continue'
    & $pnputil /add-driver (Join-Path $driver 'winawdl_regproxy.inf') | Out-Null
    if ($LASTEXITCODE -notin 0, 259, 3010) { throw "pnputil não adicionou o driver ($LASTEXITCODE)" }
    $winusb = Join-Path $driver 'nekodrop_winusb.inf'
    if (Test-Path -LiteralPath $winusb) {
        & $pnputil /add-driver $winusb | Out-Null
        if ($LASTEXITCODE -notin 0, 259, 3010) { "    pnputil não adicionou o driver WinUSB ($LASTEXITCODE)" }
    }
}

function Regras-Firewall {
    Get-NetFirewallRule -Group $Firewall -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    $ll = @{ Group = $Firewall; Direction = 'Inbound'; Action = 'Allow'; Profile = 'Any'; RemoteAddress = 'fe80::/64' }
    # três faixas, como no NekoDrop: um bloco de 100 portas reservado pelo Hyper-V/WinNAT não cobre todas
    New-NetFirewallRule @ll -DisplayName 'WacOS AirDrop receiver' -Protocol TCP -LocalPort '8771-8779', '18771-18779', '28771-28779' | Out-Null
    New-NetFirewallRule @ll -DisplayName 'WacOS AirDrop discovery' -Protocol UDP -LocalPort 5353 | Out-Null
    $motor = Join-Path $Programa 'nekodrop-airdrop.exe'
    New-NetFirewallRule -Group $Firewall -DisplayName 'WacOS AirDrop engine' -Direction Inbound -Action Allow -Profile Any `
        -Program $motor -RemoteAddress 'fe80::/64', 'LocalSubnet' | Out-Null
}

function Registrar-Servico {
    $bin = "`"$Exe`""
    $s = Get-Service -Name $Servico -ErrorAction SilentlyContinue
    $ErrorActionPreference = 'Continue'
    if ($s) {
        & sc.exe config $Servico binPath= $bin start= demand | Out-Null
    } else {
        New-Service -Name $Servico -BinaryPathName $bin -StartupType Manual -DisplayName 'WacOS AirDrop' `
            -Description 'AirDrop radio for WacOS (NekoDrop 3.1.4 engine, GPL-2.0)' | Out-Null
    }
    & sc.exe failure $Servico reset= 86400 actions= restart/5000/restart/30000/""/0 | Out-Null
    # os dados do serviço (ele junta "nekodrop" a %ProgramData%) ficam em %ProgramData%\WacOS\AirDrop\nekodrop
    $chave = "HKLM:\SYSTEM\CurrentControlSet\Services\$Servico"
    New-ItemProperty -Path $chave -Name Environment -PropertyType MultiString -Value @("ProgramData=$Dados") -Force | Out-Null
}

try {
    switch ($Acao) {
        'instalar' {
            Passo 'conferir o componente' { Conferir-Hashes $Origem }
            Passo 'parar os serviços que usam a placa' { Parar $Neko; Parar $Servico }
            Passo "copiar para $Programa" {
                New-Item -ItemType Directory -Force $Programa | Out-Null
                $ErrorActionPreference = 'Continue'
                & robocopy.exe $Origem $Programa /MIR /R:2 /W:1 /NFL /NDL /NJH /NJS /NP | Out-Null
                if ($LASTEXITCODE -ge 8) { throw "robocopy falhou ($LASTEXITCODE)" }
                $ErrorActionPreference = 'Stop'
                Conferir-Hashes $Programa
            }
            Passo 'pasta de dados só para SYSTEM e administradores' { Travar-Dados }
            Passo 'assinar e registrar o driver de registro (não se liga a nenhum dispositivo)' { Assinar-Driver }
            Passo 'adaptador TAP para Wi-Fi junto com o AirDrop' {
                try { & (Join-Path $Programa 'setup-tap.ps1') -TapSetup (Join-Path $Programa 'tap-windows.exe') | Out-Host }
                catch { "    TAP não ficou pronto ($($_.Exception.Message)); o modo simultâneo cai para sob demanda" }
            }
            Passo 'firewall (link-local)' { Regras-Firewall }
            Passo "serviço $Servico (manual)" { Registrar-Servico }
            Passo 'iniciar' { Start-Service -Name $Servico }
        }
        'iniciar' {
            if (-not (Test-Path -LiteralPath $Exe)) { throw 'componente AirDrop não instalado' }
            Parar $Neko
            Start-Service -Name $Servico
        }
        'parar' { Parar $Servico }
        'remover' {
            Parar $Servico
            $ErrorActionPreference = 'Continue'
            & sc.exe delete $Servico | Out-Null
            $ErrorActionPreference = 'Stop'
            Get-NetFirewallRule -Group $Firewall -ErrorAction SilentlyContinue | Remove-NetFirewallRule
            foreach ($store in $TrustStores) {
                Get-ChildItem "Cert:\LocalMachine\$store" | Where-Object { $_.Subject -eq $CertSubject } | Remove-Item
            }
            # O adaptador TAP fica: o setup-tap.ps1 do NekoDrop não tem um modo de remoção conhecido.
            # Remova-o pelo Gerenciador de Dispositivos se quiser.
            if (Test-Path -LiteralPath $Programa) { Remove-Item -LiteralPath $Programa -Recurse -Force }
        }
    }
    "ok: $Acao"
} catch {
    "erro: $($_.Exception.Message)"
    Stop-Transcript | Out-Null
    exit 1
}
Stop-Transcript | Out-Null
exit 0
