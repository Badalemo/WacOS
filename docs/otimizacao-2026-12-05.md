# Otimização do WacOS: 05/12/2026

Ramo do Rust `claude/rust-port-teste-23da8b`, commits `6a24415` a `992aa27`. Nada instalado no PC e nada publicado.

## Como medir

- **Shell rodando, parado:** `rust-teste\ferramentas\medir-parado.ps1 -Segundos 30` dá a CPU (% de um núcleo), a GPU 3D e a
  memória privada do WacOSShell. O script só lê contadores.
- **Dentro do Shell:** com `diag_desempenho=1` no ajustes.txt (lido ao abrir o Shell), o shell.log ganha a cada 10 s uma
  linha `desempenho:`. Ela traz:
  - a CPU nesses 10 s;
  - os WM_TIMER que acordaram a thread da interface, por janela e id;
  - para cada painel que animou: quadros, quadros perdidos, trancos (intervalo maior que 1,5 atualização da tela), pior
    intervalo, atraso entre o aviso do quadro e o tratamento, e o tempo do pedido até o 1º quadro;
  - o tempo de abrir Central, Spotlight, Notificações, Launchpad e Mission Control na thread da interface.
- **Custo de desenhar cada painel:** `rust-teste\ferramentas\medir-desenho.ps1 -Exe <WacOSShell.exe>` usa o modo foto
  (`--foto --medir=N`). Não abre janela nem mexe no Shell que está rodando. O D2D da foto é por software, então os
  números servem para comparar duas versões, não são o tempo da placa.
- `diag_memoria=1` continua dando a memória por janela.

## Tabela de partida (antes)

Shell instalado `rust-0b33986`, PC de 32 núcleos, Golden Gate com vidro real, Chrome aberto atrás:

| Medida | Valor |
|---|---|
| CPU do WacOSShell, 30 s sem mexer | 4,0 % de um núcleo |
| GPU 3D do WacOSShell | 1,1 % |
| Memória privada | 508 MB, 80 threads |
| Vidro real (do shell.log) | ~900 quadros recebidos a cada 10 s; ~200 montagens com média de 0,2 ms e pico de 1–4 ms; 12–15 ms nas "montagens lentas" (no máximo 20 por sessão) |

Despertares com o Shell parado, contados no código com os ajustes padrão (nenhum Canto Ativo, App Nap ligado):

| Quem acorda | Antes | Depois |
|---|---|---|
| App Nap: 2 threads que dormem 40 × 100 ms | ~20 por segundo | 0,5 por segundo (um sono de 4 s cada) |
| Cantos Ativos: leitura do ponteiro | 6,7 por segundo (20 perto de um canto) | 1 por segundo (só confere o ajuste) |
| Nota Rápida: leitura do ponteiro | 6,7 por segundo (33 perto do canto) | 1 por segundo |
| Relógios dos widgets coberto por app maximizado | pinta e apresenta 1× por segundo | confere 1× por segundo e não pinta |
| **Total que sai** | **~33 por segundo, mais as pinturas** | **~2,5 por segundo** |

Ficaram de propósito:
- a bandeja (200 ms): encurtar arrisca ícones que vão para a barra do Windows;
- a sentinela (250 ms): é o detector de interface travada;
- o tique da mesa (500 ms): mexe no Explorador, e as leituras de registro custam microssegundos.

## Antes e depois por mudança

Medido no modo foto, Golden Gate e Sequoia, mediana de 20 desenhos. "Abrir" refaz a lista de apps e a busca a cada vez.
"Repintar" é só o desenho.

| Painel | Abrir, antes | Abrir, depois | Repintar, antes | Repintar, depois |
|---|---|---|---|---|
| Barra e Dock | 17,2 ms | 18,4 ms | — | — |
| Central (Golden Gate) | 92 ms | 82 ms | 1,95 ms | 1,35 ms |
| Spotlight (Golden Gate) | 543 ms | 404 ms | 1,16 ms | 1,08 ms |
| Launchpad | 1.518 ms | 1.537 ms | 172 ms* | 152 ms* |
| Mission Control | 193 ms | 136 ms | — | — |
| Notificações | 19,1 ms | 19,6 ms | — | — |
| Ilha aberta | 17,8 ms | 19,3 ms | — | — |

\* Na foto, o Launchpad decodifica e desfoca o papel de parede a cada desenho. O Shell de verdade faz isso uma vez ao
abrir. As variações de abrir ficam dentro do ruído do disco e do cache de ícones.

O custo de **um** desenho ficou igual, como devia: as mudanças cortam **quantas vezes** se desenha e o trabalho que trava a
thread da interface. O ganho aparece por quadro e por segundo:

| Mudança | Commit | Antes | Depois |
|---|---|---|---|
| Medições (diag_desempenho, --medir) | 6a24415 | — | — |
| Cantos Ativos e Nota Rápida sem ação | 1183655 | 13 leituras/s do ponteiro (até 53/s perto do canto) | 2/s |
| App Nap | 8e0540a | ~20 despertares/s, mais varreduras com `app_nap=0` | 0,5/s; nada varre com `app_nap=0` |
| Fundo de manchas da Ilha grande | 0c89554 | painel inteiro repintado a 30 q/s | 15 q/s (a 30 q/s quando há outra animação) |
| Dock ampliando ou arrastando | 81ff857 | uma pintura por evento do mouse (num mouse de 1000 Hz, ~8 por quadro de 120 Hz) mais a do relógio | uma por quadro da tela |
| Estilo dos ícones memorizado | c229d32 | 2–4 leituras de ajuste e um `format!` por ícone por quadro (Dock, Launchpad, Spotlight) | uma leitura quando o ajuste muda |
| Vidro real de peça igual | 3311137 | a peça inteira (camadas, ruído, efeitos) refeita a cada quadro da Central, do Spotlight e da Ilha | refeita só quando a janela anda ou o fundo é montado de novo |
| Capa do álbum na Central | 66399e2 | cópia de centenas de KB por quadro | cópia só quando a capa muda |
| Ícone de notificação sem logo | 1a95768 | procura em disco e no Shell a cada quadro | de novo só quando chega logo novo |
| Fade dos menus da barra | 19b1be1 | 150 ms de thread da interface parada a cada menu fechado | 0 ms (o fade roda na Composição) |
| Relógios dos widgets cobertos | 992aa27 | pinta e apresenta 1×/s | não pinta |

## Depois, ao vivo no PC

Build `rust-6314a4d`, que contém todos os commits acima. Foi instalada pela sessão da barra de título às 03:08 e medida
com `diag_desempenho=1` entre 03:09 e 03:11. O Chrome tocava vídeo na frente e outras sessões compilavam.

| Medida | Valor |
|---|---|
| CPU parado, nenhum painel animando (4 janelas de 10 s) | 2,3 %, 2,8 %, 3,8 % e 4,4 % de um núcleo (antes: 4,0 % em 30 s, nas mesmas condições de uso) |
| Despertares da thread da interface por segundo, parado | 43–50 |
| ↳ equalizador da Ilha (TM_EQ, só com música tocando) | ~21 |
| ↳ bandeja (200 ms, mantida de propósito) | 5 |
| ↳ vidro real (T_RG 250 ms) | 4 |
| ↳ mesa (500 ms), monitores do Dock (500 ms) | 2 cada |
| ↳ barra de menus (relógio), Nota Rápida (agora 1 s), principal (1 s) | 1 cada |
| Dock ampliando | 513 quadros em 10 s a 175 Hz, 5 perdidos, 6 trancos, pior intervalo 18 ms, atraso médio 0,8 ms |
| Ilha animando | 184 quadros em 10 s, 0 perdidos, 1 tranco, pior intervalo 12 ms |
| Ilha, 1ª animação logo depois de subir | 82 perdidos em 112, pior 185 ms (aquecimento: fontes e ícones ainda carregando) |

Os Cantos Ativos e a Nota Rápida não aparecem mais entre os despertares frequentes. Antes, os dois juntos davam 13 por
segundo.

Próximos alvos, pelo que a medição mostrou:
- **Equalizador da Ilha:** com música tocando, repinta a Ilha inteira ~21 vezes por segundo só para mexer 4 barras.
  Feito em 914c1ef: com a forma da Ilha parada, cada quadro avisa ao DWM, pelo `Present1` com retângulo sujo, que só a
  forma (mais 24 px para a sombra) mudou. Antes ele recompunha o buffer inteiro, de ~1000x650 px. O desenho continua
  completo, então o buffer nunca fica com sobra. Instalado no PC às 03:24 (só o WacOSShell.exe, porque o Shell não mudou
  até o HEAD 87eeba1). Conferido na tela: a Ilha compacta, aberta e fechando sem resto.
  Não medido com música: na hora do teste nada tocava (a Ilha mostrava "Nothing playing").
- **Vidro real (T_RG):** a rede de segurança de 250 ms pode ir para 1–2 s, porque os ganchos de janela já avisam as
  mudanças.
- **Monitores do Dock:** o timer de 500 ms pode virar WM_DISPLAYCHANGE.
- **Primeira abertura da Ilha:** aquecer as fontes e os ícones antes de a Ilha aparecer.

## Animações

O que estava certo e continua igual:
- todas as animações usam o relógio de alta precisão (`anim::now`), nada vem de contagem de quadros;
- os painéis seguem o vblank pelo `ui::frame_clock` (DwmFlush numa thread);
- o Spotlight, a Central, a Ilha, o Mission Control e o Launchpad já usam molas.

O que mudou:
- **Fechar no meio da abertura** sai de onde estava (`anim::painel`, `anim::painel_cc`) na Central, no Spotlight, nas
  Pilhas e no Progresso. Antes pulava para opaco e só então sumia.
- **Saída do Liquid Glass:** o fade em out-expo sumia em ~10 ms e parecia um corte. Agora usa a curva de saída do sistema
  em 120 ms.
- **Saída da Central do Tahoe:** o fade linear virou a curva do sistema. Com Reduzir movimento, 150 ms em vez de 270 ms.
- **O relógio da abertura** do Spotlight e da Central de Notificações começa quando o painel aparece. Antes começava
  antes de medir o fundo e montar a lista, e os primeiros quadros da mola se perdiam.
- **Reduzir movimento** agora vale no Launchpad (sem zoom), em Espaços e no Dashboard (corte seco), no ocultar do Dock, no
  HUD de volume, no leque das Pilhas, na Nota Rápida e no gênio (desligado). Os menus fecham sem fade.

## Não feito (próximos passos)

- O papel de parede do Mission Control e do Launchpad é decodificado na thread da interface a cada abertura (100 a
  200 ms). Um cache por caminho e data resolve, mas deixa dezenas de MB fixos na RAM ou na VRAM. Fica para decidir junto
  com o trabalho de memória.
- O Dock ainda move a janela do vidro com `SetWindowPos` em pixels inteiros a cada quadro. O certo é animar o recorte
  do vidro na Composição, como a Ilha faz.
- A Central redesenha o conteúdo a cada quadro da abertura. Pode desenhar uma vez e animar só a opacidade pela
  Composição.
- O menubar consulta volume e Wi-Fi a cada 1–5 s em vez de usar avisos do Windows (IAudioEndpointVolumeCallback e
  WlanRegisterNotification).
