// ---- o Claude na Ilha (ajuste ilha_claude, desligado por padrão; incluído no ilha.rs). Enquanto o Claude Code trabalha,
// a ilha fechada vira uma atividade como o timer: a estrela do Claude girando à esquerda e os tokens da sessão à direita
// (com música tocando, a estrela entra no lugar das barrinhas). Aberta, a aba Claude mostra o uso: a sessão, a janela de
// 5 horas e o dia, com o custo estimado pelo preço da API. Os números vêm do ilha_claude.rs (só arquivos locais).

const CLAUDE_COR: Cor = Cor { r: 0.851, g: 0.467, b: 0.341, a: 1.0 };
const TM_CLAUDE: usize = 149;
const WM_IL_CLAUDE: u32 = WM_APP + 32;
/// o período armado do TM_CLAUDE (0 = desligado); re-armar a cada update_timers adiaria o disparo
static RITMO_CLAUDE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn claude_on() -> bool {
    s().claude_on
}
fn claude_ativo() -> bool {
    let st = s();
    st.claude_on && st.cl.ativo
}
/// chamado pela thread de leitura do ilha_claude quando o que aparece mudou
fn claude_aviso() {
    post(WM_IL_CLAUDE, 0, 0);
}
/// liga/desliga a leitura conforme os ajustes (no reload)
fn claude_liga() {
    let st = s();
    let on = st.claude_on && st.on && st.foto.is_none();
    crate::ilha_claude::liga(on, claude_aviso);
    if !on {
        st.cl = Default::default();
    }
    if !st.claude_on && st.tab == TAB_CLAUDE {
        st.tab = TAB_HOME;
    }
}
/// chegou um estado novo da leitura
fn claude_chegou() {
    let st = s();
    st.cl = if st.claude_on { crate::ilha_claude::estado() } else { Default::default() };
    update();
    if st.shown && !st.running && matches!(st.mode, Mode::Claude | Mode::Media | Mode::Open) {
        paint();
    }
}
/// a estrela anda: atividade fechada, as barrinhas trocadas pela estrela na música, ou a aba aberta com ele trabalhando
fn claude_anima() -> bool {
    let st = s();
    st.shown && claude_ativo() && (st.mode == Mode::Claude || (st.mode == Mode::Media && !st.t_run) || (st.mode == Mode::Open && st.tab == TAB_CLAUDE))
}
fn claude_timers() {
    let st = s();
    let ms = if claude_anima() && !crate::leve::tela_apagada() && !anim::reduce_motion() {
        if crate::leve::economia() { 100 } else { 50 }
    } else {
        0
    };
    if RITMO_CLAUDE.swap(ms, Ordering::Relaxed) != ms {
        unsafe {
            if ms > 0 {
                SetTimer(st.wnd, TM_CLAUDE, ms, None);
            } else {
                let _ = KillTimer(st.wnd, TM_CLAUDE);
            }
        }
    }
}
fn claude_tempo() -> Option<f64> {
    if claude_anima() && !anim::reduce_motion() { Some(anim::now()) } else { None }
}

/// a estrela do Claude: oito raios redondos; com `t` (ms) eles pulsam um atrás do outro e ela gira devagar
unsafe fn claude_spark(dc: &ID2D1DeviceContext, br: &ID2D1SolidColorBrush, c: Ponto, r: f32, cor: Cor, t: Option<f64>) {
    use std::f32::consts::TAU;
    let giro = t.map(|t| ((t / 7000.0) % 1.0) as f32 * TAU).unwrap_or(0.0);
    br.SetColor(&tinta(&cor));
    let traco = redondo();
    let w = (r * 0.30).max(1.3);
    for i in 0..8 {
        let a = giro + i as f32 / 8.0 * TAU;
        let k = match t {
            Some(t) => 0.55 + 0.45 * (0.5 + 0.5 * ((t / 1000.0 * 4.0) as f32 - i as f32 * TAU / 8.0).sin()),
            None => if i % 2 == 0 { 1.0 } else { 0.72 },
        };
        let (sn, cs) = a.sin_cos();
        dc.DrawLine(pt(c.x + cs * r * 0.12, c.y + sn * r * 0.12), pt(c.x + cs * r * k, c.y + sn * r * k), br, w, traco.as_ref());
    }
}
/// "45s", "2m 13s", "1h 05m"
fn claude_dur(ms: i64) -> String {
    let s_ = (ms.max(0) / 1000) as i64;
    if s_ < 60 {
        format!("{s_}s")
    } else if s_ < 3600 {
        format!("{}m {:02}s", s_ / 60, s_ % 60)
    } else {
        format!("{}h {:02}m", s_ / 3600, s_ / 60 % 60)
    }
}
fn claude_agora_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// fechada: a estrela à esquerda e os tokens da sessão à direita (com duas ou mais trabalhando, "×2" junto da estrela)
unsafe fn draw_claude_fechada(dc: &ID2D1DeviceContext, br: &ID2D1SolidColorBrush, wing_l: f32, wing_r: f32, cy: f32, closed_h: f32) {
    let st = s();
    let f = fonts();
    let r = (closed_h * 0.34).clamp(5.0, 7.5);
    claude_spark(dc, br, pt(wing_l + 9.0, cy), r, CLAUDE_COR, claude_tempo());
    if st.cl.n_ativos > 1 {
        text(dc, br, &format!("×{}", st.cl.n_ativos), &f.small, rf(wing_l + 19.0, cy - 7.0, wing_l + 44.0, cy + 7.0), GRAY);
    }
    let t = crate::ilha_claude::curto(st.cl.sessao.total());
    text(dc, br, &t, &f.wing_r, rf(wing_r - 60.0, cy - 8.0, wing_r, cy + 8.0), CLAUDE_COR);
}

/// aberta, a aba Claude (300 x 106 pt; no painel grande, ampliada pelo `aba`)
unsafe fn draw_claude(dc: &ID2D1DeviceContext, br: &ID2D1SolidColorBrush, b: RectF, y0: f32) {
    let st = s();
    let f = fonts();
    let cl = st.cl.clone();
    let (l, r) = (b.left + 14.0, b.right - 14.0);
    // a linha de cima: a estrela, "Claude Code" e o estado
    claude_spark(dc, br, pt(l + 7.0, y0 + 9.0), 7.0, CLAUDE_COR, claude_tempo());
    text(dc, br, "Claude Code", &f.title, rf(l + 20.0, y0 + 1.0, r - 110.0, y0 + 18.0), WHITE);
    let (estado, cor) = if !cl.pronto {
        (tr("Lendo…"), GRAY)
    } else if cl.ativo {
        let d = if cl.desde_ms > 0 { format!(" · {}", claude_dur(claude_agora_ms() - cl.desde_ms)) } else { String::new() };
        (format!("{}{d}", tr("Trabalhando")), CLAUDE_COR)
    } else {
        (tr("Em espera"), GRAY)
    };
    text(dc, br, &estado, &f.small_r, rf(r - 140.0, y0 + 3.0, r, y0 + 17.0), cor);
    // a sessão: o nome que o Claude Code deu e a pasta
    let mut quem = cl.nome.clone();
    if !cl.projeto.is_empty() {
        if !quem.is_empty() {
            quem.push_str(" · ");
        }
        quem.push_str(&cl.projeto);
    }
    if quem.is_empty() {
        quem = tr("Nenhuma sessão hoje");
    }
    text(dc, br, &quem, &f.sub, rf(l, y0 + 20.0, r, y0 + 35.0), GRAY);
    // três colunas: sessão, janela de 5 h e hoje
    let cw = (r - l) / 3.0;
    let falta = cl.janela_fim_ms - claude_agora_ms();
    let janela_sub = if cl.janela_fim_ms > 0 && falta > 0 {
        format!("{} {}", tr("zera em"), claude_dur(falta - falta % 60_000).replace(" 00s", "").replace(" 00m", ""))
    } else {
        tr("nenhuma aberta")
    };
    let cols: [(String, &crate::ilha_claude::Uso, String); 3] = [
        (tr("Esta sessão"), &cl.sessao, String::new()),
        (tr("Janela de 5 h"), &cl.janela, janela_sub),
        (tr("Hoje"), &cl.hoje, String::new()),
    ];
    let yc = y0 + 42.0;
    for (i, (nome, u, extra)) in cols.iter().enumerate() {
        let x = l + cw * i as f32;
        if i > 0 {
            br.SetColor(&tinta(&col(1.0, 1.0, 1.0, 0.10)));
            dc.FillRectangle(&rf(x - 6.0, yc + 2.0, x - 5.0, yc + 50.0), br);
        }
        text(dc, br, nome, &f.small, rf(x, yc, x + cw - 8.0, yc + 13.0), GRAY2);
        text(dc, br, &format!("{} tok", crate::ilha_claude::curto(u.total())), &f.title, rf(x, yc + 13.0, x + cw - 8.0, yc + 30.0), WHITE);
        let custo = if u.total() == 0 { String::new() } else { format!("≈ {}{}", crate::ilha_claude::dolar(u.custo), if u.sem_preco { "+" } else { "" }) };
        let linha = if extra.is_empty() { custo } else if custo.is_empty() { extra.clone() } else { format!("{custo} · {extra}") };
        let dica = if i == 1 && !extra.is_empty() && cl.janela_fim_ms > 0 { CLAUDE_COR } else { GRAY };
        // a janela: o custo numa linha e o "zera em" na outra (não cabem juntos em 90 pt)
        if i == 1 && !extra.is_empty() && u.total() > 0 {
            text(dc, br, &format!("≈ {}", crate::ilha_claude::dolar(u.custo)), &f.small, rf(x, yc + 30.0, x + cw - 8.0, yc + 43.0), GRAY);
            text(dc, br, extra, &f.small, rf(x, yc + 42.0, x + cw - 8.0, yc + 55.0), dica);
        } else {
            text(dc, br, &linha, &f.small, rf(x, yc + 30.0, x + cw - 8.0, yc + 43.0), if i == 1 && u.total() == 0 { GRAY2 } else { GRAY });
        }
    }
}
