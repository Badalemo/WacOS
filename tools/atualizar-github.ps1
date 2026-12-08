# Updates WacOS (System Settings > General > Software Update).
# Since 05/12/2026 WacOS is published on two places, checked in this order:
#  1. GitHub: the latest release of github.com/renzyxreal/WacOS (releases API).
#  2. GitLab, only when GitHub can't be reached or has no release: atualizacao.json on the main branch of
#     gitlab.com/renzyx/WacOS (same shape as the GitHub releases API: tag_name, published_at, body and
#     assets[].browser_download_url/digest/size); the .zip itself lives on the downloads branch.
# GitLab issue #3: the old GitHub account (renzyxx) was suspended and is never used; each place may only point to a
# package of its own project, and a package without a SHA-256 is refused.
#  -Verificar -Saida <file>: only checks (System Settings calls it when the page opens) and writes one item per line:
#     atual=<installed version>  novo=<latest version>  data=<its date>  erro=<reason>  commit=<message> (what is missing)
#  without -Verificar: downloads the .zip, extracts it to a temp folder and runs its instalar.ps1 -Atualizar -Silencioso
#     (replaces only programs, icons, sounds and tools; settings stay)
param([switch]$Verificar, [string]$Saida = '', [string]$Bin = '')
$ErrorActionPreference = 'Stop'
# where to look, in order: name, list of the latest version, and the only place its package may come from
$fontes = @(
  @{ Nome = 'GitHub'; Manifesto = 'https://api.github.com/repos/renzyxreal/WacOS/releases/latest'; Origem = 'https://github.com/renzyxreal/WacOS/releases/download/' },
  @{ Nome = 'GitLab'; Manifesto = 'https://gitlab.com/renzyx/WacOS/-/raw/main/atualizacao.json'; Origem = 'https://gitlab.com/renzyx/WacOS/' }
)
if (-not $Bin) { $Bin = Join-Path $env:LOCALAPPDATA 'Programs\WacOS\bin' }
$out = New-Object System.Collections.Generic.List[string]

function Grava { if ($Saida) { Set-Content -Encoding utf8 $Saida $out } }
function Fim($msg, $espera = 4) { if ($Verificar) { Grava; exit }; Write-Host $msg; Start-Sleep $espera; exit }
function Erro($msg) { $out.Add("erro=$msg"); Fim $msg 8 }

if (-not $Verificar) { try { $host.UI.RawUI.WindowTitle = 'WacOS - Update' } catch { } }  # no console in the automatic background install
$atual = ''
$vf = Join-Path $Bin 'versao.txt'
if (Test-Path $vf) { $v = @(Get-Content $vf); if ($v.Count -ge 1) { $atual = $v[0].Trim() } }
$out.Add("atual=$atual")
if (-not $Verificar) { Write-Host "Installed WacOS: $(if ($atual) { $atual } else { 'unknown version' })" }

$h = @{ 'User-Agent' = 'WacOS-atualizador' }
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$rel = $null; $origem = ''; $falhas = @()
foreach ($f in $fontes) {
  if (-not $Verificar) { Write-Host "Looking for the latest version on $($f.Nome)..." }
  try {
    $r = Invoke-RestMethod -Headers $h -Uri $f.Manifesto -TimeoutSec 20
    if ($r -and $r.tag_name) { $rel = $r; $origem = $f.Origem; break }
    $falhas += "$($f.Nome): no release"
  } catch { $falhas += "$($f.Nome): $($_.Exception.Message)" }
}
if (-not $rel) { Erro "could not reach GitHub or GitLab ($($falhas -join '; '))" }
$novo = [string]$rel.tag_name
$out.Add("novo=$novo")
if ($rel.published_at) { try { $out.Add("data=$(([datetime]$rel.published_at).ToLocalTime().ToString('dd/MM/yyyy HH:mm'))") } catch { } }
if ($atual -and $atual -eq $novo) { Fim 'WacOS is up to date.' }

# what changes: the release notes
$msgs = @()
if ($rel.body) { $msgs = @(([string]$rel.body) -split "`n" | ForEach-Object { $_.Trim().TrimStart('-', '*', ' ') } | Where-Object { $_ }) }
foreach ($m in ($msgs | Select-Object -First 40)) { $out.Add("commit=$m") }
if ($Verificar) { Fim '' }

Write-Host "Latest version: $novo"
if ($msgs) { Write-Host 'What changes:'; $msgs | Select-Object -First 20 | ForEach-Object { Write-Host "  - $_" } }
$zips = @($rel.assets) | Where-Object { $_.name -like '*.zip' }
$asset = $zips | Where-Object { $_.name -like 'WacOS*.zip' } | Select-Object -First 1
if (-not $asset) { $asset = $zips | Where-Object { $_.name -notlike 'AuthUX*' } | Select-Object -First 1 }
if (-not $asset) { Fim 'The latest release has no .zip package.' 8 }
$url = [string]$asset.browser_download_url
# only a package of the project itself, and only with its SHA-256 (GitLab issue #3: fail closed)
if (-not $url.StartsWith($origem, [StringComparison]::OrdinalIgnoreCase)) { Fim 'The package is not on the WacOS project. Nothing was installed.' 8 }
if (-not ([string]$asset.digest -match '^sha256:([0-9a-fA-F]{64})$')) { Fim 'The package has no SHA-256 to check. Nothing was installed.' 8 }
$sha = $Matches[1].ToUpper()
$tmp = Join-Path $env:TEMP ('wacos-atualizar-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $tmp | Out-Null
$zip = Join-Path $tmp ([IO.Path]::GetFileName([string]$asset.name))
Write-Host "Downloading $($asset.name)$(if ($asset.size) { " ($([math]::Round($asset.size / 1MB)) MB)" })..."
$ProgressPreference = 'SilentlyContinue'  # the PowerShell progress bar makes downloads very slow
Invoke-WebRequest -UseBasicParsing -Headers $h -Uri $url -OutFile $zip
if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $sha) { Remove-Item $tmp -Recurse -Force; Fim 'The download does not match the published package (SHA-256). Nothing was installed.' 8 }
Write-Host 'SHA-256 checked.'
Write-Host 'Extracting...'
Expand-Archive $zip (Join-Path $tmp 'pacote') -Force
$script = Get-ChildItem (Join-Path $tmp 'pacote') -Recurse -Filter instalar.ps1 | Select-Object -First 1
if (-not $script) { Fim 'The package has no instalar.ps1.' 8 }
Write-Host 'Installing (only the files that changed; WacOS closes and reopens by itself)...'
# in this same PowerShell, no second PowerShell started on the downloaded file
& $script.FullName -Atualizar -Silencioso
Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
Fim "Done: WacOS $novo installed."
