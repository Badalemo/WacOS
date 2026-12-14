//! Navegação opcional. Histórico de pesquisas restrito à janela.
use super::*;
use std::time::Instant;

pub const PREFIXO: &str = "wacos-settings:";
pub const CHAVE: &str = "ajustes_navegacao";

#[derive(Default)]
pub struct Navegacao {
    pub recentes: Vec<String>,
    pub selecao: Option<usize>,
    pub voltar: Option<Hit>,
    pub linhas: Vec<Hit>,
    pub caminhos: Vec<(usize, RectF)>,
    pub transicao: Option<(Instant, f32)>,
}

pub fn ativa() -> bool {
    SETTINGS.get().get(CHAVE).is_none_or(|s| s == "1")
}

pub fn sinonimos(id: &str) -> &'static str {
    match id {
        "rede" => "internet ethernet lan conexão connection networking router",
        "wifi" => "internet wireless wlan hotspot wi fi sem fio",
        "som" => "sound audio speaker speakers headphones earbuds output input mic fones",
        "telas" => "display screen monitor brightness resolution screen scaling brilho",
        "aparencia" => "dark mode light mode colour color accent theme tema escuro",
        "fundo" => "desktop background wallpaper papel de parede",
        "energia" => "charging power sleep battery energia bateria",
        "bluetooth" => "pair pairing emparelhar",
        "bloqueio" => "lock screen timeout screensaver",
        "dock" => "taskbar desktop dock barra de tarefas",
        "privacidade" => "permissions privacy microphone camera location permissões",
        "teclado" => "typing keyboard hotkeys shortcuts atalhos",
        "trackpad" => "touchpad gestures gestos",
        "geral" => "storage disk space updates installed apps uninstall language idioma",
        _ => "",
    }
}

pub fn lembrar() {
    if !ativa() || !searching() {
        return;
    }
    let termo = a().search.string().trim().to_owned();
    if termo.is_empty() || termo.len() > 128 || termo.starts_with(PREFIXO) {
        return;
    }
    let recentes = &mut a().nav.recentes;
    recentes.retain(|s| !s.eq_ignore_ascii_case(&termo));
    recentes.insert(0, termo);
    recentes.truncate(5);
}

pub fn recentes_visiveis() -> bool {
    a().search_focus && a().search.is_empty() && !a().nav.recentes.is_empty() && ativa()
}

pub fn recentes(c: &Ctx) {
    if !recentes_visiveis() || a().sheet.open {
        return;
    }
    let Some(campo) = a().hits.iter().find(|h| h.kind == H::Search).copied() else {
        return;
    };
    let n = a().nav.recentes.len();
    let x = campo.r.left;
    let fim = campo.r.right;
    let y = campo.r.bottom + 5.0;
    let caixa = rf(x, y, fim, y + 32.0 + n as f32 * 27.0);
    unsafe {
        fill_rr(
            c,
            caixa,
            9.0,
            if c.dark {
                rgb(52, 52, 55, 1.0)
            } else {
                rgb(250, 250, 252, 1.0)
            },
        );
        stroke_rr(c, caixa, 9.0, c.line, 1.0);
    }
    let limpar = tr_pick("Limpar", "Clear");
    let meio = fim - text_width_literal(&limpar, &c.note) - 16.0;
    text_raw(
        c,
        &tr_pick("Recentes", "Recent"),
        rf(x + 10.0, y, meio, y + 28.0),
        &c.note,
        c.text2,
    );
    text_raw(
        c,
        &limpar,
        rf(meio + 4.0, y, fim - 4.0, y + 28.0),
        &c.note,
        c.accent,
    );
    a().hits.push(hit(H::Recente, caixa, -2, 0));
    a().hits
        .push(hit(H::Recente, rf(meio, y, fim, y + 28.0), -1, 0));
    for i in 0..n {
        let top = y + 27.0 + i as f32 * 27.0;
        let r = rf(x + 4.0, top, fim - 4.0, top + 27.0);
        if selecionado(i) {
            unsafe {
                fill_rr(c, r, 6.0, Cor { a: 0.2, ..c.accent });
            }
        }
        let termo = a().nav.recentes[i].clone();
        text_raw(
            c,
            &termo,
            rf(x + 10.0, top, fim - 8.0, top + 27.0),
            &c.body,
            c.text,
        );
        a().hits.push(hit(H::Recente, r, i as i32, 0));
    }
}

pub fn usar_recente(i: i32) {
    a().search_focus = true;
    a().nav.selecao = None;
    if i == -1 {
        a().nav.recentes.clear();
    } else if let Some(s) = a().nav.recentes.get(i as usize).cloned() {
        a().search.set_text(&s, true);
        update_side_visible();
    }
    invalidate();
}

pub fn selecionado(i: usize) -> bool {
    a().search_focus && a().nav.selecao == Some(i)
}

pub fn tecla(v: VIRTUAL_KEY) -> bool {
    if !ativa() {
        return false;
    }
    if v == VK_ESCAPE && a().nav.selecao.take().is_some() {
        invalidate();
        return true;
    }
    let recentes = recentes_visiveis();
    if v == VK_RETURN && recentes {
        if let Some(i) = a().nav.selecao {
            usar_recente(i as i32);
        }
        return true;
    }
    if (v != VK_UP && v != VK_DOWN) || (!recentes && !searching()) {
        return false;
    }
    let n = if recentes {
        a().nav.recentes.len()
    } else {
        a().side_visible.len()
    };
    if n == 0 {
        return true;
    }
    let i = match (a().nav.selecao, v == VK_DOWN) {
        (Some(i), true) => (i + 1).min(n - 1),
        (Some(i), false) => i.saturating_sub(1),
        (None, true) => 0,
        (None, false) => n - 1,
    };
    a().nav.selecao = Some(i);
    if !recentes {
        if let Some(h) = a()
            .hits
            .iter()
            .find(|h| h.kind == H::Side && h.b == i as i32)
            .copied()
        {
            let bottom = client_dip().1 - 10.0;
            let top = if leo() {
                a().m.tool_h
            } else {
                sidebar_clip(a().m, client_dip().1).top
            };
            let dy = if h.r.top < top {
                h.r.top - top
            } else {
                (h.r.bottom - bottom).max(0.0)
            };
            if leo() {
                rola_para(rolo_px() + dy, false)
            } else {
                side_rola_para(side_rolo_px() + dy, false)
            }
        }
    }
    invalidate();
    true
}

pub fn transicao(direcao: f32) {
    if ativa() && !modo_foto() && setting("reduzir_movimento", "0") != "1" {
        a().nav.transicao = Some((Instant::now(), direcao));
    }
}

pub fn deslocamento() -> f32 {
    let Some((inicio, dir)) = a().nav.transicao else {
        return 0.0;
    };
    let t = (1.0 - inicio.elapsed().as_secs_f32() / 0.16).max(0.0);
    if t == 0.0 {
        a().nav.transicao = None;
    }
    dir * 16.0 * t * t * t
}

fn menu(p: Ponto, itens: &[Item]) -> i32 {
    let sc = a().scale;
    let pos = app2d::to_screen(a().hwnd, (p.x * sc) as i32, (p.y * sc) as i32);
    ctxmenu::show_items(a().hwnd, pos, itens)
}

pub fn historico(h: Hit) {
    let atual = a().hist_at;
    let itens: Vec<_> = (0..atual)
        .rev()
        .take(20)
        .map(|i| {
            let e = &a().hist[i as usize];
            let nome = &sidebar_items()[e.side as usize].name;
            let caminho = std::iter::once(tr(nome))
                .chain(e.stack.iter().map(|(s, _)| tr(s)))
                .collect::<Vec<_>>()
                .join(busca::SEPARADOR_CAMINHO);
            Item::new(caminho, i + 1)
        })
        .collect();
    if itens.is_empty() {
        return;
    }
    let id = menu(pt(h.r.left, h.r.bottom), &itens);
    if id > 0 {
        a().leo_all = false;
        go(id - 1 - atual);
    }
}

pub fn caminho(pos: usize, p: Ponto) -> bool {
    let Some((_, r)) = a()
        .nav
        .caminhos
        .iter()
        .find(|(n, r)| *n == pos && inr(r, p))
        .copied()
    else {
        return false;
    };
    let vis = a().side_desenhada.clone();
    let Some((i, Some(res))) = vis.get(pos) else {
        return false;
    };
    let fonte = if leo() {
        a().f.lf_sc.clone()
    } else {
        a().f.small.clone()
    };
    unsafe {
        let Ok(layout) =
            dw().CreateTextLayout(&w(&res.caminho), &fonte, r.right - r.left, r.bottom - r.top)
        else {
            return false;
        };
        let mut dentro = FALSE;
        let mut fim = FALSE;
        let mut metrica = DWRITE_HIT_TEST_METRICS::default();
        if layout
            .HitTestPoint(
                p.x - r.left,
                p.y - r.top,
                &mut fim,
                &mut dentro,
                &mut metrica,
            )
            .is_err()
            || !dentro.as_bool()
        {
            return false;
        }
        let mut inicio = 0;
        for (n, nome) in res.caminho.split(busca::SEPARADOR_CAMINHO).enumerate() {
            let final_nome = inicio + nome.encode_utf16().count();
            if (inicio..final_nome).contains(&(metrica.textPosition as usize))
                && n <= res.rota.len()
            {
                lembrar();
                return abrir_rota(*i, &res.rota[..n]);
            }
            inicio = final_nome + busca::SEPARADOR_CAMINHO.encode_utf16().count();
        }
    }
    false
}

// O link identifica a linha pelo rótulo original, mesmo depois de trocar o idioma.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
struct Destino {
    painel: String,
    rota: Vec<String>,
    grupo: String,
    linha: String,
    ocorrencia: usize,
}

fn rotulo(r: &Row) -> &str {
    if r.label.is_empty() {
        &r.button
    } else {
        &r.label
    }
}

impl Destino {
    fn atual(h: Hit) -> Option<Self> {
        let e = a().hist.get(a().hist_at as usize)?;
        let pg = a().page.clone();
        let grupo = pg.groups.get(h.a as usize)?;
        let linha = rotulo(grupo.rows.get(h.b as usize)?);
        if linha.is_empty() {
            return None;
        }
        let ocorrencia = pg
            .groups
            .iter()
            .enumerate()
            .take(h.a as usize + 1)
            .filter(|(_, g)| g.title == grupo.title)
            .map(|(i, g)| {
                g.rows
                    .iter()
                    .take(if i == h.a as usize {
                        h.b as usize
                    } else {
                        g.rows.len()
                    })
                    .filter(|r| rotulo(r) == linha)
                    .count()
            })
            .sum();
        Some(Self {
            painel: sidebar_items()[e.side as usize].id.clone(),
            rota: e.stack.iter().map(|(s, _)| s.clone()).collect(),
            grupo: grupo.title.clone(),
            linha: linha.into(),
            ocorrencia,
        })
    }

    fn localizar(&self, pg: &Page) -> Option<Alvo> {
        pg.groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.title == self.grupo)
            .flat_map(|(grupo, g)| {
                g.rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| rotulo(r) == self.linha)
                    .map(move |(i, _)| Alvo {
                        grupo,
                        linha: Some(i),
                    })
            })
            .nth(self.ocorrencia)
    }

    fn link(&self) -> String {
        use std::fmt::Write;
        let mut s = PREFIXO.to_owned();
        for b in serde_json::to_vec(self).unwrap() {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                s.push(b as char);
            } else {
                let _ = write!(s, "%{b:02X}");
            }
        }
        s
    }

    fn ler(s: &str) -> Option<Self> {
        let s = s.strip_prefix(PREFIXO)?;
        if s.len() > 16384 {
            return None;
        }
        let mut bytes = s.bytes();
        let mut json = Vec::new();
        while let Some(b) = bytes.next() {
            let valor = if b == b'%' {
                let alto = (bytes.next()? as char).to_digit(16)?;
                let baixo = (bytes.next()? as char).to_digit(16)?;
                (alto * 16 + baixo) as u8
            } else {
                b
            };
            json.push(valor);
        }
        let dest: Self = serde_json::from_slice(&json).ok()?;
        (dest.rota.len() <= 16 && !dest.linha.is_empty()).then_some(dest)
    }
}

pub fn abrir_link(s: &str) -> bool {
    if !s.starts_with(PREFIXO) || !ativa() {
        return false;
    }
    let Some(dest) = Destino::ler(s) else {
        return false;
    };
    let Some(i) = sidebar_items().iter().position(|it| it.id == dest.painel) else {
        return false;
    };
    a().search_focus = false;
    a().search.set_text("", false);
    update_side_visible();
    if abrir_rota(i, &dest.rota) {
        a().foco_busca = dest.localizar(&a().page).map(|alvo| FocoBusca {
            alvo,
            revelar: true,
            area: None,
        });
    }
    if a().foco_busca.is_none() && !modo_foto() {
        mostrar_ajuda(
            &tr_pick("Ajustes", "Settings"),
            &tr_pick(
                "O ajuste deste link não está disponível.",
                "The setting in this link is unavailable.",
            ),
        );
    }
    invalidate();
    true
}

fn ajuda(r: &Row, grupo: &Group) -> String {
    if !r.detail.is_empty() {
        return tr(&r.detail);
    }
    if !grupo.subtitle.is_empty() {
        return tr(&grupo.subtitle);
    }
    match r.label.as_str() {
        "Ampliação" => tr_pick(
            "Os ícones aumentam ao passar o ponteiro sobre o Dock.",
            "Icons grow as you move the pointer over the Dock.",
        ),
        "Tamanho da ampliação" => tr_pick(
            "Define o tamanho máximo dos ícones sob o ponteiro. Ative Ampliação para ajustar.",
            "Sets the largest icon size under the pointer. Turn on Magnification to adjust it.",
        ),
        "Posição na tela" => tr_pick(
            "Escolha em qual borda da tela o Dock aparece.",
            "Choose which screen edge holds the Dock.",
        ),
        "Ocultar o Dock" => tr_pick(
            "Oculte o Dock automaticamente ou quando uma janela alcançar a borda.",
            "Hide the Dock automatically or when a window reaches its edge.",
        ),
        _ if r.kind == Kind::Slider => {
            format!("{}: {} – {}", tr_pick("Intervalo", "Range"), r.min, r.max)
        }
        _ if r.kind == Kind::Popup => r
            .options
            .iter()
            .filter(|s| s.as_str() != "-")
            .map(|s| tr(s.trim_start_matches('!')))
            .collect::<Vec<_>>()
            .join(" · "),
        _ => String::new(),
    }
}

fn padrao(r: &Row) -> Option<F0> {
    if !r.enabled {
        return None;
    }
    if r.has_def {
        let valor = r.def;
        let set = r.set_f.clone()?;
        return Some(Rc::new(move || set(valor)));
    }
    if let Some(valor) = r.padrao_bool {
        let set = r.set.clone()?;
        return Some(Rc::new(move || set(valor)));
    }
    if let Some(valor) = r.padrao_opcao {
        let set = r.set_idx.clone()?;
        return Some(Rc::new(move || set(valor)));
    }
    None
}

fn mostrar_ajuda(titulo: &str, mensagem: &str) {
    unsafe {
        MessageBoxW(
            a().hwnd,
            &HSTRING::from(mensagem),
            &HSTRING::from(titulo),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn contexto(p: Ponto) {
    if !ativa() || a().sheet.open {
        return;
    }
    if let Some(h) = hit_at(p) {
        if h.kind == H::Back {
            historico(h);
            return;
        }
        if h.kind == H::Side {
            let vis = a().side_desenhada.clone();
            if let Some((_, Some(res))) = vis.get(h.b as usize) {
                if menu(
                    p,
                    &[Item::new(
                        tr_pick("Copiar caminho", "Copy Settings Path"),
                        1,
                    )],
                ) == 1
                {
                    clipboard_set_text(a().hwnd, &res.caminho);
                }
            }
            return;
        }
        if matches!(h.kind, H::Recente | H::Search) {
            return;
        }
    }
    if p.y < a().m.tool_h {
        return;
    }
    let Some(h) = a().nav.linhas.iter().find(|h| inr(&h.r, p)).copied() else {
        return;
    };
    let Some(row) = row_of(&h) else { return };
    let Some(dest) = Destino::atual(h) else {
        return;
    };
    let info = ajuda(&row, &a().page.groups[h.a as usize]);
    let reset = padrao(&row);
    let mut itens = vec![Item::new(
        tr_pick("Copiar link do ajuste", "Copy Settings Link"),
        1,
    )];
    if !info.is_empty() {
        itens.push(Item::new(
            tr_pick("Ajuda sobre este ajuste", "Help for This Setting"),
            2,
        ));
    }
    if reset.is_some() {
        itens.push(Item::sep());
        itens.push(Item::new(tr_pick("Restaurar padrão", "Restore Default"), 3));
    }
    match menu(p, &itens) {
        1 => {
            clipboard_set_text(a().hwnd, &dest.link());
        }
        2 => mostrar_ajuda(&tr(rotulo(&row)), &info),
        3 => {
            if let Some(restaurar) = reset {
                restaurar();
                show_page();
                invalidate();
            }
        }
        _ => {}
    }
}

pub fn botao_ajuda(c: &Ctx, x: f32, y: f32) {
    if !a().nav_ativa {
        return;
    }
    let r = rf(x - 9.0, y - 9.0, x + 9.0, y + 9.0);
    unsafe {
        stroke_rr(c, r, 9.0, c.text2, 1.0);
    }
    text_raw(c, "?", r, &c.center, c.text);
    a().hits.push(hit(H::Ajuda, r, 0, 0));
}

pub fn ajuda_pagina() {
    let page = a().page.clone();
    let mut linhas = Vec::new();
    for g in &page.groups {
        for r in &g.rows {
            if r.nota || r.label.is_empty() || r.kind == Kind::Custom {
                continue;
            }
            let info = ajuda(r, g);
            if !info.is_empty()
                && info.len() < 300
                && !linhas.iter().any(|s: &String| s.ends_with(&info))
            {
                linhas.push(format!("{}\n{}", tr(&r.label), info));
                if linhas.len() >= 3 {
                    break;
                }
            }
        }
        if linhas.len() >= 3 {
            break;
        }
    }
    linhas.push(tr_pick("Clique com o botão direito em um ajuste para copiar um link ou restaurar o padrão quando disponível. Cole links na busca.","Right-click a setting to copy its link or restore its default where available. Paste links into search."));
    mostrar_ajuda(&tr(&page.title), &linhas.join("\n\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_preserva_unicode_e_rejeita_entradas_invalidas() {
        let destino = Destino {
            painel: "dock".into(),
            rota: vec!["Personalizar o Dock".into()],
            grupo: "A & B".into(),
            linha: "Ampliação 100%".into(),
            ocorrencia: 0,
        };
        assert_eq!(Destino::ler(&destino.link()), Some(destino));
        for s in [
            "wacos-settings:%",
            "wacos-settings:%xx",
            "wacos-settings:[]",
            "ms-settings:display",
        ] {
            assert!(Destino::ler(s).is_none());
        }
    }
    #[test]
    fn restauracao_exige_padrao_e_controle_ativo() {
        let valor = Rc::new(std::cell::Cell::new(0.0));
        let copia = valor.clone();
        let mut r = slider("Size", 16.0, 128.0, || 64.0, move |v| copia.set(v), "", "");
        assert!(padrao(&r).is_none());
        r.has_def = true;
        r.def = 48.0;
        padrao(&r).unwrap()();
        assert_eq!(valor.get(), 48.0);
        r.enabled = false;
        assert!(padrao(&r).is_none());
    }
}
