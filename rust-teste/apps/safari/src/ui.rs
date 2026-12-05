//! O desenho do Safari nos três temas. Medidas (pt):
//! - Golden Gate (macOS 27), das capturas do 512 Pixels (2x): barra de 52; semáforos de 14 com 23 entre centros, o
//!   1º a 25,75; cápsulas de 36 a 8 do topo: barra lateral 95..158, voltar/avançar 166,5..239, campo centrado na
//!   janela (455 numa janela de 1108), compartilhar/+/abas numa cápsula de 111 a 8 da borda. Página Inicial (227):
//!   coluna de 726, títulos em negrito de 20, ícones de 68 a cada 93, linhas de 131. Visão Geral: cartões de
//!   238 × 170 com faixa de título de 26, 19 entre eles.
//! - Tahoe (Safari 26): as mesmas cápsulas de vidro (36 pt, como nos apps do Tahoe), barra clara que segue o fundo
//!   da página, abas em pílulas numa canaleta.
//! - Sequoia (Safari 18): botões soltos (só ganham fundo no hover), campo arredondado (raio 8) cinza, semáforos de
//!   12 a cada 20, barra de abas separada de 30 com a aba ativa da cor da barra.

use comum::app2d::{self, *};
use comum::ctxmenu::{self, Item};
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::DirectWrite::*;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::Graphics::Imaging::*;
use comum::windows::Win32::System::Com::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::windows::core::Interface;
use comum::*;

use crate::texto::t;
use crate::{a, cmd, dados, tf, Acao, Secao, Tema, Vista};

pub const BARRA: f32 = 52.0;
const LATERAL_W: f32 = 250.0;

pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub lateral: RectF,
    pub barra: RectF,
    pub abas: RectF,
    pub favs: RectF,
    pub busca: RectF,
    /// faixa "Adicionar ao Safari" numa página de extensão da Chrome Web Store
    pub loja: RectF,
    pub pagina: RectF,
}

// ------------------------------------------------------------------ animações
// cada uma é (início, duração) em ms; o timer 5 da janela redesenha a ~60 qps enquanto alguma corre
static ANIM: Global<Vec<(&'static str, u32, u32)>> = Global::new(Vec::new());
pub fn animar(nome: &'static str, dur: u32) {
    if app2d::modo_foto() {
        return;
    }
    let v = ANIM.get();
    v.retain(|x| x.0 != nome);
    v.push((nome, crate::tick(), dur));
    unsafe {
        comum::windows::Win32::UI::WindowsAndMessaging::SetTimer(a().hwnd, 5, 15, None);
    }
}
/// 0..1 com desaceleração (a curva "ease out" do macOS); 1 quando parada
/// a mola (como a do SwiftUI: resposta ~0,4 s, amortecimento 0,72): passa um pouco do ponto e assenta; 1 parada
pub fn anim(nome: &str) -> f32 {
    let Some(x) = ANIM.get().iter().find(|x| x.0 == nome) else { return 1.0 };
    let t = crate::tick().wrapping_sub(x.1) as f32 / 1000.0;
    if t * 1000.0 >= x.2 as f32 {
        return 1.0;
    }
    mola(t, 0.40, 0.72)
}
fn mola(t: f32, resposta: f32, amort: f32) -> f32 {
    let w0 = 2.0 * std::f32::consts::PI / resposta;
    let wd = w0 * (1.0 - amort * amort).sqrt();
    let e = (-amort * w0 * t).exp();
    1.0 - e * ((wd * t).cos() + (amort * w0 / wd) * (wd * t).sin())
}
/// sem passar do ponto (esmaecer, cores): ease-out
pub fn anim_suave(nome: &str) -> f32 {
    let Some(x) = ANIM.get().iter().find(|x| x.0 == nome) else { return 1.0 };
    let t = (crate::tick().wrapping_sub(x.1) as f32 / (x.2.max(1) as f32 * 0.6)).clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}
/// timer 5: avança; devolve se a página precisa ser reposicionada (barra lateral, busca)
pub fn tique_anim() -> bool {
    let agora = crate::tick();
    let v = ANIM.get();
    let mexe_pagina = v.iter().any(|x| matches!(x.0, "lateral" | "busca"));
    v.retain(|x| agora.wrapping_sub(x.1) < x.2 + 20);
    if v.is_empty() {
        unsafe {
            let _ = comum::windows::Win32::UI::WindowsAndMessaging::KillTimer(a().hwnd, 5);
        }
    }
    crate::invalidar();
    mexe_pagina
}

/// o efeito da borda de rolagem (Safari 26/27): só nos temas de vidro
pub fn borda_de_rolagem() -> bool {
    a().tema != Tema::Sequoia
}

fn liquid() -> bool {
    a().tema != Tema::Sequoia
}
fn tem_barra_abas() -> bool {
    a().ajustes.layout != "compacto" && (a().abas.len() > 1 || a().ajustes.sempre_barra_abas) && a().vista != Vista::VisaoAbas
}

pub fn layout() -> Layout {
    let mut l = layout_base();
    if crate::barra_oculta() {
        // tela cheia: a página ocupa tudo; a barra volta com o mouse no alto
        l.pagina = rf(0.0, 0.0, l.w, l.h);
    }
    l
}
/// onde termina a moldura (barra + abas + favoritos) na tela cheia revelada
pub fn layout_cheio() -> f32 {
    layout_base().pagina.top
}
fn layout_base() -> Layout {
    let sz = size();
    let (w, h) = (sz.width, sz.height);
    // a barra lateral entra e sai deslizando pela esquerda
    let p = anim("lateral");
    let abertura = if a().ajustes.barra_lateral { p } else { 1.0 - p };
    let lat = abertura > 0.001 && a().vista == Vista::Pagina;
    let fora = (1.0 - abertura) * (LATERAL_W + 16.0);
    let lateral = if !lat {
        rf(0.0, 0.0, 0.0, h)
    } else if liquid() {
        rf(8.0 - fora, 8.0, 8.0 + LATERAL_W - fora, h - 8.0)
    } else {
        rf(-fora, 0.0, LATERAL_W - fora, h)
    };
    let x0 = if lat { lateral.right.max(0.0) } else { 0.0 };
    let barra = rf(x0, 0.0, w, BARRA);
    let mut y = BARRA;
    let ab = if tem_barra_abas() { if liquid() { 38.0 } else { 30.0 } } else { 0.0 };
    let abas = rf(x0, y, w, y + ab);
    y += ab;
    let fv = if a().ajustes.barra_favoritos && a().vista == Vista::Pagina { 28.0 } else { 0.0 };
    let favs = rf(x0, y, w, y + fv);
    y += fv;
    let bh = if a().busca.is_some() && a().vista == Vista::Pagina { 34.0 * anim("busca") } else { 0.0 };
    let busca = rf(x0, y, w, y + bh);
    y += bh;
    let lh = if a().vista == Vista::Pagina && !a().privado && !a().abas.is_empty() && !a().cur().inicio && crate::extensoes::id_da_loja(&a().cur().url).is_some() { 44.0 } else { 0.0 };
    let loja = rf(x0, y, w, y + lh);
    y += lh;
    let pagina = rf(if lat && liquid() { (lateral.right + 8.0 * abertura).max(0.0) } else { x0 }, y, w, h);
    Layout { w, h, lateral, barra, abas, favs, busca, loja, pagina }
}

// ------------------------------------------------------------------ cores
pub fn fundo_pagina() -> Cor {
    let e = crate::escuro();
    match a().tema {
        Tema::Golden => if e { rgb(30, 30, 30, 1.0) } else { rgb(227, 227, 227, 1.0) },
        Tema::Tahoe => if e { rgb(30, 30, 32, 1.0) } else { rgb(245, 245, 247, 1.0) },
        Tema::Sequoia => if e { rgb(36, 36, 38, 1.0) } else { rgb(240, 240, 240, 1.0) },
    }
}
fn cor_barra_base() -> Cor {
    let e = crate::escuro();
    match a().tema {
        Tema::Golden => if e { rgb(40, 40, 40, 1.0) } else { rgb(242, 242, 242, 1.0) },
        Tema::Tahoe => if e { rgb(36, 36, 38, 1.0) } else { rgb(250, 250, 251, 1.0) },
        Tema::Sequoia => if e { rgb(50, 50, 52, 1.0) } else { rgb(244, 244, 244, 1.0) },
    }
}
/// a cor da barra: a do site (Ajustes > Abas > Mostrar cor na barra de abas) ou a do tema
fn cor_barra() -> Cor {
    let usa_site = a().ajustes.cor_na_barra && a().vista == Vista::Pagina && !a().privado;
    if usa_site {
        if let Some(c) = a().cur().cor.filter(|_| !a().cur().inicio) {
            return c;
        }
    }
    if a().privado && a().tema == Tema::Sequoia {
        return if crate::escuro() { rgb(40, 40, 42, 1.0) } else { rgb(236, 236, 238, 1.0) };
    }
    cor_barra_base()
}
fn luminancia(c: Cor) -> f32 {
    0.299 * c.r + 0.587 * c.g + 0.114 * c.b
}
/// texto e ícones sobre a barra
fn tinta(fundo: Cor) -> Cor {
    if luminancia(fundo) < 0.5 {
        rgb(240, 240, 242, 1.0)
    } else {
        rgb(40, 40, 42, 1.0)
    }
}
fn tinta2(fundo: Cor) -> Cor {
    if luminancia(fundo) < 0.5 {
        rgb(255, 255, 255, 0.55)
    } else {
        rgb(0, 0, 0, 0.45)
    }
}
fn mistura(a_: Cor, b: Cor, k: f32) -> Cor {
    col(a_.r + (b.r - a_.r) * k, a_.g + (b.g - a_.g) * k, a_.b + (b.b - a_.b) * k, 1.0)
}
fn texto_c() -> Cor {
    if crate::escuro() {
        rgb(236, 236, 238, 1.0)
    } else {
        rgb(29, 29, 31, 1.0)
    }
}
fn cinza_c() -> Cor {
    if crate::escuro() {
        rgb(152, 152, 157, 1.0)
    } else {
        rgb(110, 110, 115, 1.0)
    }
}
fn azul() -> Cor {
    rgb(0, 122, 255, 1.0)
}
/// "rgb(36, 56, 74)" / "#24384a" -> cor
pub fn cor_css(s: &str) -> Option<Cor> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        let h: String = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.to_string() };
        if h.len() >= 6 {
            let v = u32::from_str_radix(&h[..6], 16).ok()?;
            return Some(rgb((v >> 16) as i32 & 255, (v >> 8) as i32 & 255, v as i32 & 255, 1.0));
        }
        return None;
    }
    let i = s.find('(')?;
    let n: Vec<f32> = s[i + 1..].trim_end_matches(')').split([',', ' ', '/']).filter_map(|x| x.trim().parse().ok()).collect();
    if n.len() < 3 {
        return None;
    }
    if n.len() > 3 && n[3] < 0.9 {
        return None;
    }
    Some(rgb(n[0] as i32, n[1] as i32, n[2] as i32, 1.0))
}

// ------------------------------------------------------------------ fontes e ícones
pub fn fontes() {
    use DWRITE_TEXT_ALIGNMENT_CENTER as C;
    use DWRITE_TEXT_ALIGNMENT_LEADING as L;
    use DWRITE_TEXT_ALIGNMENT_TRAILING as T;
    let disp = if has_font("SF Pro Display") { Some("SF Pro Display".to_string()) } else { None };
    let ic = icon_family();
    let f = |s: f32, w_: DWRITE_FONT_WEIGHT, al: DWRITE_TEXT_ALIGNMENT, fam: Option<&str>| fmt_full(s, w_, al, false, fam);
    let wrap = fmt_full(13.0, DWRITE_FONT_WEIGHT_NORMAL, L, true, None);
    let wrapc = fmt_full(12.0, DWRITE_FONT_WEIGHT_NORMAL, C, true, None);
    unsafe {
        let _ = wrap.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        let _ = wrapc.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
    }
    let n = DWRITE_FONT_WEIGHT_NORMAL;
    let m = DWRITE_FONT_WEIGHT_MEDIUM;
    let b = DWRITE_FONT_WEIGHT_BOLD;
    let sb = DWRITE_FONT_WEIGHT_SEMI_BOLD;
    let t_ = &mut a().tf;
    for (k, v) in [
        ("campo", f(13.0, n, C, None)),
        ("campoL", f(13.0, n, L, None)),
        ("aba", f(12.0, n, C, None)),
        ("abaL", f(12.0, n, L, None)),
        ("abaB", f(12.0, m, C, None)),
        ("secao", f(20.0, b, L, disp.as_deref())),
        ("rotulo", f(12.0, n, C, None)),
        ("mono", f(30.0, m, C, disp.as_deref())),
        ("corpo", f(13.0, n, L, None)),
        ("corpoB", f(13.0, sb, L, None)),
        ("corpoC", f(13.0, n, C, None)),
        ("corpoR", f(13.0, n, T, None)),
        ("peq", f(11.0, n, L, None)),
        ("peqC", f(11.0, n, C, None)),
        ("lat", f(13.0, n, L, None)),
        ("latB", f(11.0, sb, L, None)),
        ("titulo", f(22.0, b, L, disp.as_deref())),
        ("grande", f(40.0, b, L, disp.as_deref())),
        ("wrap", wrap),
        ("wrapc", wrapc),
        ("i11", f(11.0, n, C, Some(&ic))),
        ("i12", f(12.0, n, C, Some(&ic))),
        ("i14", f(14.0, n, C, Some(&ic))),
        ("i16", f(16.0, n, C, Some(&ic))),
        ("i18", f(18.0, n, C, Some(&ic))),
        ("i24", f(24.0, n, C, Some(&ic))),
        ("i32", f(32.0, n, C, Some(&ic))),
    ] {
        t_.insert(k, v);
    }
}

pub fn carregar_icones() {
    let p = dados::pasta().join("icones");
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(d) = n.strip_suffix(".png") {
                if let Ok(b) = std::fs::read(e.path()) {
                    a().icones_dom.insert(d.to_string(), b);
                }
            }
        }
    }
}

pub fn vidro_dos_menus() {
    ctxmenu::init();
    ctxmenu::set_glass(ctxmenu::Glass { liquid: liquid(), golden: a().tema == Tema::Golden, leopard: false, alpha: None });
}

/// PNG -> bitmap do Direct2D no rt atual (cache por chave e pelo rt: no modo --foto o rt é outro)
fn bitmap(chave: (u32, u8), png: &[u8]) -> Option<ID2D1Bitmap> {
    let rtp = rt().as_raw() as usize;
    if let Some((r, n, b)) = a().bitmaps.get(&chave) {
        if *r == rtp && *n == png.len() {
            return Some(b.clone());
        }
    }
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let st = wic.CreateStream().ok()?;
        st.InitializeFromMemory(png).ok()?;
        let dec = wic.CreateDecoderFromStream(&st, std::ptr::null(), WICDecodeMetadataCacheOnLoad).ok()?;
        let fr = dec.GetFrame(0).ok()?;
        let cv = wic.CreateFormatConverter().ok()?;
        cv.Initialize(&fr, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let b = rt().CreateBitmapFromWicBitmap(&cv, None).ok()?;
        a().bitmaps.insert(chave, (rtp, png.len(), b.clone()));
        Some(b)
    }
}
fn chave_dom(d: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in d.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    h | 0x8000_0000
}
fn desenha_bmp(b: &ID2D1Bitmap, r: RectF, alpha: f32) {
    unsafe {
        rt().DrawBitmap(b, Some(&r), alpha, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
    }
}
/// imagem cobrindo r (corta o que sobra embaixo/à direita, como a miniatura do Safari)
fn desenha_bmp_cobre(b: &ID2D1Bitmap, r: RectF) {
    unsafe {
        let s = b.GetSize();
        if s.width <= 0.0 || s.height <= 0.0 {
            return;
        }
        let k = ((r.right - r.left) / s.width).max((r.bottom - r.top) / s.height);
        let src = rf(0.0, 0.0, (r.right - r.left) / k, (r.bottom - r.top) / k);
        rt().DrawBitmap(b, Some(&r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src));
    }
}
fn icone_do_site(url: &str, chave_aba: Option<u32>) -> Option<ID2D1Bitmap> {
    if let Some(id) = chave_aba {
        if let Some(png) = a().aba(id).and_then(|t| t.icone.clone()) {
            return bitmap((id, 0), &png);
        }
    }
    let d = dados::dominio(url);
    let png = a().icones_dom.get(&d)?.clone();
    bitmap((chave_dom(&d), 2), &png)
}

// ------------------------------------------------------------------ peças
fn hit(r: RectF, ac: Acao) {
    a().hits.push((r, ac));
}
fn quente(r: &RectF) -> bool {
    let (x, y) = a().mouse;
    in_rect(r, x, y)
}
fn glifo(g: &str, tam: &str, r: RectF, c: Cor) {
    text(g, tf(tam), r, c);
}
fn centro(r: &RectF) -> Ponto {
    pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
}
fn linha(x0: f32, y0: f32, x1: f32, y1: f32, c: Cor, w_: f32) {
    line(pt(x0, y0), pt(x1, y1), c, w_);
}
/// sombra leve embaixo de um cartão
fn sombra(r: RectF, rad: f32, forte: f32) {
    for k in 1..=3 {
        let k = k as f32;
        fill(rf(r.left - k * 0.3, r.top + k * 0.5, r.right + k * 0.3, r.bottom + k), col(0.0, 0.0, 0.0, 0.025 * forte), rad + k);
    }
}
/// cápsula de vidro (Tahoe e Golden Gate) sobre a barra de cor `fundo`
fn capsula(r: RectF, fundo: Cor) {
    let rad = (r.bottom - r.top) / 2.0;
    let e = luminancia(fundo) < 0.5;
    match a().tema {
        Tema::Tahoe => {
            // vidro mais presente: corpo claro, sombra e o contorno especular
            sombra(r, rad, if e { 2.5 } else { 1.4 });
            fill(r, if e { mistura(fundo, rgb(255, 255, 255, 1.0), 0.13) } else { mistura(fundo, rgb(255, 255, 255, 1.0), 0.85) }, rad);
            stroke_rect(inflate(r, -0.5), if e { col(1.0, 1.0, 1.0, 0.18) } else { col(1.0, 1.0, 1.0, 0.9) }, rad - 0.5, 1.0);
            stroke_rect(r, if e { col(0.0, 0.0, 0.0, 0.35) } else { col(0.0, 0.0, 0.0, 0.07) }, rad, 0.5);
        }
        _ => {
            // macOS 27: quase chapado, um tom acima da barra e um fio fino
            fill(r, if e { mistura(fundo, rgb(255, 255, 255, 1.0), 0.08) } else { mistura(fundo, rgb(255, 255, 255, 1.0), 0.55) }, rad);
            stroke_rect(r, if e { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.075) }, rad, 0.75);
        }
    }
}
/// botão com glifo: no Sequoia é solto (fundo só no hover); nos outros fica dentro da cápsula
fn botao(r: RectF, ac: Acao, g: &str, tam: &str, fundo: Cor, ligado: bool) {
    let hot = quente(&r) && ligado;
    if hot {
        let c = if luminancia(fundo) < 0.5 { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.065) };
        if liquid() {
            let rad = (r.bottom - r.top) / 2.0;
            fill(inflate(r, -3.0), c, rad - 3.0);
        } else {
            fill(r, c, 6.0);
        }
    }
    let mut c = tinta(fundo);
    if !ligado {
        c.a = 0.3;
    }
    glifo(g, tam, r, c);
    if ligado {
        hit(r, ac);
    }
}
/// o ícone da barra lateral (retângulo com a coluna da esquerda)
fn icone_lateral(r: RectF, c: Cor) {
    let p = centro(&r);
    let (w_, h) = (17.0, 13.0);
    let q = rf(p.x - w_ / 2.0, p.y - h / 2.0, p.x + w_ / 2.0, p.y + h / 2.0);
    stroke_rect(q, c, 3.0, 1.3);
    linha(q.left + 6.0, q.top, q.left + 6.0, q.bottom, c, 1.3);
    for k in 0..3 {
        let y = q.top + 3.2 + k as f32 * 2.3;
        linha(q.left + 2.0, y, q.left + 4.2, y, c, 1.0);
    }
}
/// o ícone da Visão Geral das abas (dois quadrados sobrepostos)
fn icone_abas(r: RectF, c: Cor) {
    let p = centro(&r);
    stroke_rect(rf(p.x - 5.5, p.y - 4.0, p.x + 6.0, p.y + 7.5), c, 2.5, 1.3);
    linha(p.x - 8.0, p.y + 3.0, p.x - 8.0, p.y - 5.5, c, 1.3);
    linha(p.x - 8.0, p.y - 6.5, p.x - 8.0, p.y - 6.5, c, 1.3);
    linha(p.x - 7.0, p.y - 7.5, p.x + 2.5, p.y - 7.5, c, 1.3);
}
/// o ícone do menu da página (três linhas, a de baixo mais curta)
fn icone_menu_pagina(r: RectF, c: Cor) {
    let p = centro(&r);
    linha(p.x - 7.0, p.y - 4.0, p.x + 7.0, p.y - 4.0, c, 1.3);
    linha(p.x - 7.0, p.y, p.x + 7.0, p.y, c, 1.3);
    linha(p.x - 7.0, p.y + 4.0, p.x + 2.0, p.y + 4.0, c, 1.3);
}
fn icone_compartilhar(r: RectF, c: Cor) {
    let p = centro(&r);
    let q = rf(p.x - 6.0, p.y - 2.0, p.x + 6.0, p.y + 8.0);
    linha(q.left, q.top, q.left - 0.0, q.bottom, c, 1.3);
    linha(q.left, q.bottom, q.right, q.bottom, c, 1.3);
    linha(q.right, q.bottom, q.right, q.top, c, 1.3);
    linha(q.left, q.top, q.left + 3.0, q.top, c, 1.3);
    linha(q.right - 3.0, q.top, q.right, q.top, c, 1.3);
    linha(p.x, p.y + 3.0, p.x, p.y - 9.0, c, 1.3);
    linha(p.x - 3.5, p.y - 5.5, p.x, p.y - 9.0, c, 1.3);
    linha(p.x + 3.5, p.y - 5.5, p.x, p.y - 9.0, c, 1.3);
}
fn icone_mais(r: RectF, c: Cor) {
    let p = centro(&r);
    linha(p.x - 7.5, p.y, p.x + 7.5, p.y, c, 1.4);
    linha(p.x, p.y - 7.5, p.x, p.y + 7.5, c, 1.4);
}
fn chevron(r: RectF, c: Cor, dir: i32, k: f32) {
    let p = centro(&r);
    match dir {
        0 => {
            // esquerda
            linha(p.x + 2.5 * k, p.y - 6.0 * k, p.x - 3.5 * k, p.y, c, 1.5);
            linha(p.x - 3.5 * k, p.y, p.x + 2.5 * k, p.y + 6.0 * k, c, 1.5);
        }
        1 => {
            linha(p.x - 2.5 * k, p.y - 6.0 * k, p.x + 3.5 * k, p.y, c, 1.5);
            linha(p.x + 3.5 * k, p.y, p.x - 2.5 * k, p.y + 6.0 * k, c, 1.5);
        }
        _ => {
            // para baixo
            linha(p.x - 4.0 * k, p.y - 2.0 * k, p.x, p.y + 2.0 * k, c, 1.4);
            linha(p.x, p.y + 2.0 * k, p.x + 4.0 * k, p.y - 2.0 * k, c, 1.4);
        }
    }
}
fn icone_recarregar(r: RectF, c: Cor) {
    glifo("\u{E72C}", "i12", r, c);
}
fn icone_lupa(r: RectF, c: Cor) {
    let p = centro(&r);
    circle(pt(p.x - 1.5, p.y - 1.5), 5.0, c, false, 1.4);
    linha(p.x + 2.2, p.y + 2.2, p.x + 6.0, p.y + 6.0, c, 1.5);
}

fn semaforos(cy: f32, x0: f32) {
    let e = crate::escuro();
    let golden = a().tema == Tema::Golden;
    let (raio, passo, x1) = if liquid() { (7.0, 23.0, 25.75) } else { (6.0, 20.0, 20.0) };
    let aceso = a().ativo || a().luzes;
    let cores = semaforo::pick([rgb(255, 95, 87, 1.0), rgb(254, 188, 46, 1.0), rgb(40, 200, 64, 1.0)], semaforo::Kind::Fill);
    for (i, c) in cores.into_iter().enumerate() {
        let x = x0 + x1 + i as f32 * passo;
        let p = pt(x, cy);
        if aceso && golden {
            unsafe { semaforo::draw_mac27(rt(), i, p, raio, if e { 0.14 } else { 0.0 }) };
        } else {
            let face = if aceso { c } else if e { rgb(86, 86, 89, 1.0) } else { rgb(202, 202, 205, 1.0) };
            circle(p, raio, face, true, 0.0);
            circle(p, raio - 0.3, col(0.0, 0.0, 0.0, 0.15), false, 0.6);
        }
        hit(rf(x - 10.0, cy - 10.0, x + 10.0, cy + 10.0), [Acao::Fechar, Acao::Minimizar, Acao::Ampliar][i]);
        if a().luzes {
            let k = col(0.1, 0.06, 0.04, 0.72);
            match i {
                0 => {
                    linha(x - 2.6, cy - 2.6, x + 2.6, cy + 2.6, k, 1.15);
                    linha(x - 2.6, cy + 2.6, x + 2.6, cy - 2.6, k, 1.15);
                }
                1 => linha(x - 3.2, cy, x + 3.2, cy, k, 1.15),
                _ => {
                    linha(x - 3.0, cy + 2.5, x + 2.5, cy - 3.0, k, 1.15);
                    linha(x - 3.0, cy + 2.5, x - 3.0, cy, k, 1.15);
                    linha(x + 2.5, cy - 3.0, x, cy - 3.0, k, 1.15);
                }
            }
        }
    }
}

// ------------------------------------------------------------------ barra de ferramentas
static COR_CAMPO: Global<Cor> = Global::new(col(1.0, 1.0, 1.0, 1.0));
static RET_CAMPO: Global<RectF> = Global::new(rf(0.0, 0.0, 0.0, 0.0));
static RET_BUSCA: Global<RectF> = Global::new(rf(0.0, 0.0, 0.0, 0.0));

fn texto_do_campo() -> (String, bool) {
    if a().vista != Vista::Pagina {
        return (String::new(), true);
    }
    let tb = a().cur();
    if tb.inicio || tb.url.is_empty() {
        return (String::new(), true);
    }
    if let Some(q) = dados::termo_da_busca(&tb.url) {
        return (q, false);
    }
    if a().ajustes.endereco_completo {
        return (tb.url.clone(), false);
    }
    let d = dados::dominio(&tb.url);
    (if d.is_empty() { tb.url.clone() } else { d }, false)
}

fn barra(l: &Layout) {
    let fundo = cor_barra();
    let golden = a().tema == Tema::Golden;
    let r = l.barra;
    // fundo da barra (na lateral do Sequoia a barra começa depois dela)
    fill(rf(if liquid() { 0.0 } else { r.left }, 0.0, l.w, BARRA), fundo, 0.0);
    let lat_aberta = l.lateral.right > l.lateral.left;
    if liquid() {
        // Tahoe: sem fio, uma sombra curta (o efeito da borda de rolagem); Golden Gate: um fio
        if a().tema == Tahoe_() {
            for k in 0..6 {
                fill(rf(r.left, BARRA + k as f32, l.w, BARRA + k as f32 + 1.0), col(0.0, 0.0, 0.0, 0.035 * (1.0 - k as f32 / 6.0)), 0.0);
            }
        } else {
            fill(rf(r.left, BARRA - 0.5, l.w, BARRA), col(0.0, 0.0, 0.0, if luminancia(fundo) < 0.5 { 0.5 } else { 0.1 }), 0.0);
        }
    } else {
        fill(rf(r.left, BARRA - 1.0, l.w, BARRA), if luminancia(fundo) < 0.5 { col(0.0, 0.0, 0.0, 0.5) } else { col(0.0, 0.0, 0.0, 0.11) }, 0.0);
    }
    let tc = tinta(fundo);
    let tb = a().cur();
    let (pode_voltar, pode_avancar) = (tb.voltar && !tb.inicio, tb.avancar && !tb.inicio);
    let tem_dl = !a().downloads.is_empty();
    // --- esquerda
    let mut x;
    if liquid() {
        if !lat_aberta {
            semaforos(25.75, 0.0);
            x = 95.0;
        } else {
            x = r.left + 8.0;
        }
        if !lat_aberta {
            let c1 = rf(x, 8.0, x + 63.0, 44.0);
            capsula(c1, fundo);
            botao(rf(c1.left + 2.0, 8.0, c1.left + 40.0, 44.0), Acao::Lateral, "", "i16", fundo, true);
            icone_lateral(rf(c1.left + 2.0, 8.0, c1.left + 40.0, 44.0), tc);
            botao(rf(c1.left + 38.0, 8.0, c1.right - 2.0, 44.0), Acao::Grupos, "", "i12", fundo, true);
            chevron(rf(c1.left + 38.0, 8.0, c1.right - 4.0, 44.0), tc, 2, 1.0);
            x = c1.right + 8.5;
        }
        let c2 = rf(x, 8.0, x + 72.5, 44.0);
        capsula(c2, fundo);
        let (bv, ba) = (rf(c2.left + 2.0, 8.0, c2.left + 36.0, 44.0), rf(c2.left + 36.5, 8.0, c2.right - 2.0, 44.0));
        botao(bv, Acao::Voltar, "", "i14", fundo, pode_voltar);
        botao(ba, Acao::Avancar, "", "i14", fundo, pode_avancar);
        let mut cv = tc;
        if !pode_voltar {
            cv.a = 0.3;
        }
        chevron(bv, cv, 0, 1.0);
        let mut ca = tc;
        if !pode_avancar {
            ca.a = 0.3;
        }
        chevron(ba, ca, 1, 1.0);
        linha(c2.left + 36.25, 17.0, c2.left + 36.25, 35.0, tinta2(fundo), 0.6);
        x = c2.right;
    } else {
        if !lat_aberta {
            semaforos(26.0, 0.0);
            x = 78.0;
            let bl = rf(x, 12.0, x + 30.0, 40.0);
            botao(bl, Acao::Lateral, "", "i16", fundo, true);
            icone_lateral(bl, tc);
            let bg = rf(bl.right, 12.0, bl.right + 16.0, 40.0);
            botao(bg, Acao::Grupos, "", "i12", fundo, true);
            chevron(bg, tc, 2, 0.9);
            x = bg.right + 12.0;
        } else {
            x = r.left + 10.0;
        }
        let bv = rf(x, 12.0, x + 30.0, 40.0);
        let ba = rf(bv.right + 4.0, 12.0, bv.right + 34.0, 40.0);
        botao(bv, Acao::Voltar, "", "i14", fundo, pode_voltar);
        botao(ba, Acao::Avancar, "", "i14", fundo, pode_avancar);
        let mut cv = tc;
        if !pode_voltar {
            cv.a = 0.3;
        }
        chevron(bv, cv, 0, 1.0);
        let mut ca = tc;
        if !pode_avancar {
            ca.a = 0.3;
        }
        chevron(ba, ca, 1, 1.0);
        x = ba.right;
    }
    // --- direita
    let dir_ini;
    if liquid() {
        let c3 = rf(l.w - 8.0 - 111.0, 8.0, l.w - 8.0, 44.0);
        capsula(c3, fundo);
        let passo = 35.5;
        let bs = [rf(c3.left + 2.0, 8.0, c3.left + 2.0 + passo, 44.0), rf(c3.left + 2.0 + passo, 8.0, c3.left + 2.0 + 2.0 * passo, 44.0), rf(c3.left + 2.0 + 2.0 * passo, 8.0, c3.right - 2.0, 44.0)];
        let tem_pagina = !a().cur().inicio && a().vista == Vista::Pagina;
        botao(bs[0], Acao::Compartilhar, "", "i14", fundo, tem_pagina);
        let mut cs = tc;
        if !tem_pagina {
            cs.a = 0.3;
        }
        icone_compartilhar(bs[0], cs);
        botao(bs[1], Acao::NovaAba, "", "i14", fundo, true);
        icone_mais(bs[1], tc);
        botao(bs[2], Acao::VisaoAbas, "", "i14", fundo, true);
        icone_abas(bs[2], tc);
        dir_ini = if tem_dl {
            let d = rf(c3.left - 44.0, 8.0, c3.left - 8.0, 44.0);
            capsula(d, fundo);
            botao(d, Acao::Downloads, "\u{E896}", "i14", fundo, true);
            progresso_dl(d, tc);
            d.left
        } else {
            c3.left
        };
    } else {
        let bt = rf(l.w - 44.0, 12.0, l.w - 14.0, 40.0);
        let bm = rf(bt.left - 36.0, 12.0, bt.left - 6.0, 40.0);
        let bs = rf(bm.left - 36.0, 12.0, bm.left - 6.0, 40.0);
        let tem_pagina = !a().cur().inicio && a().vista == Vista::Pagina;
        botao(bs, Acao::Compartilhar, "", "i14", fundo, tem_pagina);
        let mut cs = tc;
        if !tem_pagina {
            cs.a = 0.3;
        }
        icone_compartilhar(bs, cs);
        botao(bm, Acao::NovaAba, "", "i14", fundo, true);
        icone_mais(bm, tc);
        botao(bt, Acao::VisaoAbas, "", "i14", fundo, true);
        icone_abas(bt, tc);
        dir_ini = if tem_dl {
            let d = rf(bs.left - 36.0, 12.0, bs.left - 6.0, 40.0);
            botao(d, Acao::Downloads, "\u{E896}", "i14", fundo, true);
            progresso_dl(d, tc);
            d.left
        } else {
            bs.left
        };
    }
    // --- extensões ligadas: ícones numa cápsula (Tahoe/Golden) ou soltos (Sequoia), à esquerda dos botões da direita
    let mut dir_ini = dir_ini;
    let ocultas = dados::extensoes_ocultas();
    let exts: Vec<usize> = if a().privado { Vec::new() } else { (0..a().extensoes.len()).filter(|i| a().extensoes[*i].ativa && !ocultas.contains(&a().extensoes[*i].id)).take(6).collect() };
    if !exts.is_empty() && l.w > 760.0 {
        let passo = if liquid() { 34.0 } else { 32.0 };
        let largura = exts.len() as f32 * passo + if liquid() { 6.0 } else { 0.0 };
        let cap = if liquid() { rf(dir_ini - 8.0 - largura, 8.0, dir_ini - 8.0, 44.0) } else { rf(dir_ini - 6.0 - largura, 12.0, dir_ini - 6.0, 40.0) };
        if liquid() {
            capsula(cap, fundo);
        }
        for (k, i) in exts.iter().enumerate() {
            let x0 = cap.left + if liquid() { 3.0 } else { 0.0 } + k as f32 * passo;
            let b = rf(x0, cap.top + if liquid() { 2.0 } else { 0.0 }, x0 + passo, cap.bottom - if liquid() { 2.0 } else { 0.0 });
            botao(b, Acao::Extensao(*i), "", "i14", fundo, true);
            let e = &a().extensoes[*i];
            let (id, png) = (e.id.clone(), e.icone.clone());
            let c = centro(&b);
            let ic = rf(c.x - 9.0, c.y - 9.0, c.x + 9.0, c.y + 9.0);
            match png.and_then(|p| bitmap((chave_dom(&id), 2), &p)) {
                Some(bm) => desenha_bmp(&bm, ic, 1.0),
                None => glifo("\u{EA86}", "i14", b, tc),
            }
        }
        dir_ini = cap.left;
    }
    // --- campo de endereço (ou, no layout compacto, as abas com o campo na ativa)
    let esq = x + if liquid() { 12.0 } else { 14.0 };
    let dir = dir_ini - if liquid() { 12.0 } else { 14.0 };
    if a().ajustes.layout == "compacto" && a().abas.len() > 1 && a().vista == Vista::Pagina {
        abas_compactas(esq, dir, fundo);
        return;
    }
    let larg_desejada = if liquid() { (l.w * 0.41).clamp(260.0, 700.0) } else { ((l.w - r.left) * 0.5).clamp(260.0, 760.0) };
    let larg = larg_desejada.min(dir - esq).max(120.0);
    let mut cx = l.w / 2.0;
    if cx - larg / 2.0 < esq {
        cx = esq + larg / 2.0;
    }
    if cx + larg / 2.0 > dir {
        cx = dir - larg / 2.0;
    }
    let campo = if liquid() { rf(cx - larg / 2.0, 8.0, cx + larg / 2.0, 44.0) } else { rf(cx - larg / 2.0, 11.0, cx + larg / 2.0, 41.0) };
    campo_endereco(campo, fundo, golden);
}

#[allow(non_snake_case)]
fn Tahoe_() -> Tema {
    Tema::Tahoe
}

fn progresso_dl(r: RectF, c: Cor) {
    let ativos: Vec<&crate::Download> = a().downloads.iter().filter(|d| d.estado == 0).collect();
    if ativos.is_empty() {
        return;
    }
    let (rec, tot): (i64, i64) = ativos.iter().fold((0, 0), |s, d| (s.0 + d.recebido, s.1 + d.total.max(1)));
    let p = (rec as f32 / tot.max(1) as f32).clamp(0.0, 1.0);
    let y = r.bottom - 9.0;
    let (x0, x1) = (r.left + 8.0, r.right - 8.0);
    fill(rf(x0, y, x1, y + 2.0), col(c.r, c.g, c.b, 0.2), 1.0);
    fill(rf(x0, y, x0 + (x1 - x0) * p, y + 2.0), azul(), 1.0);
}

fn campo_endereco(campo: RectF, fundo: Cor, golden: bool) {
    let e = luminancia(fundo) < 0.5;
    let rad = if liquid() { (campo.bottom - campo.top) / 2.0 } else { 8.0 };
    // janela privada: o campo fica escuro com texto branco
    let privado = a().privado;
    let cor_fundo_campo;
    if privado {
        cor_fundo_campo = rgb(62, 62, 66, 1.0);
        if liquid() {
            sombra(campo, rad, 1.0);
        }
        fill(campo, cor_fundo_campo, rad);
    } else if liquid() {
        capsula(campo, fundo);
        cor_fundo_campo = if a().tema == Tema::Tahoe {
            if e { mistura(fundo, rgb(255, 255, 255, 1.0), 0.13) } else { mistura(fundo, rgb(255, 255, 255, 1.0), 0.85) }
        } else if e {
            mistura(fundo, rgb(255, 255, 255, 1.0), 0.08)
        } else {
            mistura(fundo, rgb(255, 255, 255, 1.0), 0.55)
        };
    } else {
        cor_fundo_campo = if e { mistura(fundo, rgb(255, 255, 255, 1.0), 0.12) } else { mistura(fundo, rgb(0, 0, 0, 1.0), 0.065) };
        fill(campo, cor_fundo_campo, rad);
    }
    *COR_CAMPO.get() = cor_fundo_campo;
    *RET_CAMPO.get() = campo;
    let tc = if privado { rgb(245, 245, 247, 1.0) } else { tinta(fundo) };
    let t2 = if privado { rgb(255, 255, 255, 0.55) } else { tinta2(fundo) };
    let (txt, vazio) = texto_do_campo();
    let tb_carregando = a().cur().carregando && !a().cur().inicio;
    hit(campo, crate::Acao::Endereco);
    if a().editando {
        // em foco: a lupa à esquerda e o endereço inteiro (o campo de texto fica por cima)
        icone_lupa(rf(campo.left + 10.0, campo.top, campo.left + 30.0, campo.bottom), t2);
        return;
    }
    if vazio {
        // "Buscar ou digitar o nome do site": no Golden Gate com o campo vazio a lupa fica à esquerda (foco) ou
        // centrada com o texto (Visão Geral)
        let ph = t("Search or enter website name");
        let f = tf("campo");
        let tw = text_w(f, &ph);
        let centralizado = a().vista == Vista::VisaoAbas || !golden;
        let x_txt = if centralizado { (campo.left + campo.right) / 2.0 - (tw + 22.0) / 2.0 + 22.0 } else { campo.left + 36.0 };
        let lupa = rf(x_txt - 24.0, campo.top, x_txt - 4.0, campo.bottom);
        icone_lupa(lupa, t2);
        text(&ph, tf("campoL"), rf(x_txt, campo.top, campo.right - 12.0, campo.bottom), t2);
        if privado {
            text(&t("Private"), tf("campoL"), rf(campo.right - 70.0, campo.top, campo.right - 10.0, campo.bottom), rgb(255, 255, 255, 0.7));
        }
    } else {
        let bm = rf(campo.left + 6.0, campo.top, campo.left + 34.0, campo.bottom);
        // o menu da página: no Sequoia fica um botãozinho à esquerda; com Leitor ligado, fica azul
        let leitor = a().cur().leitor;
        if quente(&bm) {
            fill(inflate(bm, -4.0), if e || privado { col(1.0, 1.0, 1.0, 0.12) } else { col(0.0, 0.0, 0.0, 0.07) }, 6.0);
        }
        icone_menu_pagina(bm, if leitor { azul() } else { tc });
        hit(bm, Acao::MenuPagina);
        let br_ = rf(campo.right - 32.0, campo.top, campo.right - 6.0, campo.bottom);
        if quente(&br_) {
            fill(inflate(br_, -4.0), if e || privado { col(1.0, 1.0, 1.0, 0.12) } else { col(0.0, 0.0, 0.0, 0.07) }, 6.0);
        }
        if tb_carregando {
            glifo("\u{E711}", "i11", br_, tc);
        } else {
            icone_recarregar(br_, tc);
        }
        hit(br_, Acao::Recarregar);
        // a aba toca som: o alto-falante à direita no campo (clicar deixa muda)
        let at = a().atual;
        if a().abas[at].som || a().abas[at].mudo {
            alto_falante(rf(br_.left - 24.0, (campo.top + campo.bottom) / 2.0 - 9.0, br_.left - 4.0, (campo.top + campo.bottom) / 2.0 + 9.0), at, tc);
        }
        let f = tf("campo");
        let zona = rf(campo.left + 36.0, campo.top, campo.right - 34.0, campo.bottom);
        // https: cadeado discreto antes do domínio (como o Safari, só quando não é seguro aparece o aviso)
        let url = a().cur().url.clone();
        let seguro = url.starts_with("https://");
        let tw = text_w(f, &txt).min(zona.right - zona.left - 20.0);
        let cx = (zona.left + zona.right) / 2.0;
        if !seguro && url.starts_with("http://") {
            let aviso = t("Not Secure");
            let aw = text_w(f, &aviso) + 8.0;
            text(&aviso, tf("campoL"), rf(cx - (tw + aw) / 2.0, campo.top, cx - (tw + aw) / 2.0 + aw, campo.bottom), rgb(220, 60, 50, 1.0));
            text(&txt, tf("campoL"), rf(cx - (tw + aw) / 2.0 + aw, campo.top, zona.right, campo.bottom), tc);
        } else {
            text(&txt, f, zona, tc);
        }
        // progresso do carregamento: a linha azul embaixo do campo
        if tb_carregando {
            let y = campo.bottom - 2.0;
            push_clip(rf(campo.left + rad / 2.0, y, campo.right - rad / 2.0, campo.bottom));
            let fase = (unsafe { comum::windows::Win32::System::SystemInformation::GetTickCount() } % 1600) as f32 / 1600.0;
            let w_ = campo.right - campo.left;
            fill(rf(campo.left, y, campo.left + w_ * (0.3 + 0.6 * fase), campo.bottom), azul(), 0.0);
            pop_clip();
            unsafe {
                let _ = comum::windows::Win32::UI::WindowsAndMessaging::SetTimer(a().hwnd, 3, 120, None);
            }
        }
    }
}

fn abas_compactas(esq: f32, dir: f32, fundo: Cor) {
    // a aba ativa é o próprio campo; as outras ficam ao lado como pílulas com ícone e título
    let n = a().abas.len();
    let atual = a().atual;
    let outras = (n - 1) as f32;
    let largura = dir - esq;
    let w_outra = ((largura * 0.45) / outras).clamp(36.0, 170.0);
    let w_ativa = (largura - w_outra * outras - 6.0 * outras).max(160.0);
    let mut x = esq;
    for i in 0..n {
        let w_ = if i == atual { w_ativa } else if a().abas[i].fixada { 36.0 } else { w_outra };
        let r = if liquid() { rf(x, 8.0, x + w_, 44.0) } else { rf(x, 11.0, x + w_, 41.0) };
        if i == atual {
            campo_endereco(r, fundo, a().tema == Tema::Golden);
        } else {
            if quente(&r) {
                fill(r, if luminancia(fundo) < 0.5 { col(1.0, 1.0, 1.0, 0.08) } else { col(0.0, 0.0, 0.0, 0.05) }, if liquid() { 18.0 } else { 8.0 });
            }
            let tbx = &a().abas[i];
            let (url, id, titulo) = (tbx.url.clone(), tbx.id, if tbx.inicio { t("Start Page") } else { tbx.titulo.clone() });
            let ic = rf(r.left + 8.0, r.top + (r.bottom - r.top) / 2.0 - 8.0, r.left + 24.0, r.top + (r.bottom - r.top) / 2.0 + 8.0);
            if let Some(b) = icone_do_site(&url, Some(id)) {
                desenha_bmp(&b, ic, 1.0);
            } else {
                glifo("\u{E774}", "i12", ic, tinta2(fundo));
            }
            if w_ > 60.0 && !a().abas[i].fixada {
                text(&titulo, tf("abaL"), rf(ic.right + 6.0, r.top, r.right - 8.0, r.bottom), tinta(fundo));
            }
            hit(r, Acao::Aba(i));
        }
        x += w_ + 6.0;
    }
}

// ------------------------------------------------------------------ barra de abas (layout separado)
fn barra_abas(l: &Layout) {
    let r = l.abas;
    if r.bottom <= r.top {
        return;
    }
    let fundo = cor_barra();
    let e = luminancia(fundo) < 0.5;
    let n = a().abas.len();
    let atual = a().atual;
    match a().tema {
        Tema::Sequoia => {
            // trilho mais escuro; a aba ativa tem a cor da barra; fios entre as inativas
            fill(r, mistura(fundo, if e { rgb(0, 0, 0, 1.0) } else { rgb(0, 0, 0, 1.0) }, if e { 0.28 } else { 0.075 }), 0.0);
            fill(rf(r.left, r.bottom - 1.0, r.right, r.bottom), col(0.0, 0.0, 0.0, if e { 0.5 } else { 0.12 }), 0.0);
            let mais = rf(r.right - 30.0, r.top, r.right, r.bottom);
            let pos = posicoes_abas(r.left, mais.left);
            for i in 0..n {
                let (x, w_) = pos[i];
                let ab = rf(x, r.top, x + w_, r.bottom - 1.0);
                if i == atual {
                    fill(rf(ab.left, ab.top, ab.right, ab.bottom + 1.0), fundo, 0.0);
                } else {
                    if quente(&ab) {
                        fill(ab, col(0.0, 0.0, 0.0, if e { 0.12 } else { 0.035 }), 0.0);
                    }
                    if i + 1 != atual && i + 1 < n {
                        fill(rf(ab.right - 1.0, ab.top + 7.0, ab.right, ab.bottom - 6.0), col(0.0, 0.0, 0.0, if e { 0.5 } else { 0.13 }), 0.0);
                    }
                }
                conteudo_aba(i, ab, fundo, i == atual);
            }
            botao(inflate(mais, -3.0), Acao::NovaAba, "", "i12", fundo, true);
            let p = centro(&mais);
            let tc = tinta2(fundo);
            linha(p.x - 5.0, p.y, p.x + 5.0, p.y, tc, 1.2);
            linha(p.x, p.y - 5.0, p.x, p.y + 5.0, tc, 1.2);
        }
        _ => {
            // Safari 26: pílulas afundadas numa canaleta; a ativa se destaca
            fill(r, fundo, 0.0);
            let canal = rf(r.left + 8.0, r.top + 3.0, r.right - 8.0, r.bottom - 7.0);
            let rad = (canal.bottom - canal.top) / 2.0;
            fill(canal, if e { col(0.0, 0.0, 0.0, 0.28) } else { col(0.0, 0.0, 0.0, 0.055) }, rad);
            let pos = posicoes_abas(canal.left + 2.0, canal.right - 2.0);
            for i in 0..n {
                let (x, w_) = pos[i];
                let ab = rf(x + 1.0, canal.top + 2.0, x + w_ - 1.0, canal.bottom - 2.0);
                let rr_ = (ab.bottom - ab.top) / 2.0;
                if i == atual {
                    sombra(ab, rr_, 1.0);
                    fill(ab, if e { mistura(fundo, rgb(255, 255, 255, 1.0), 0.16) } else { rgb(255, 255, 255, 1.0) }, rr_);
                    if a().tema == Tema::Tahoe {
                        stroke_rect(inflate(ab, -0.5), col(1.0, 1.0, 1.0, if e { 0.15 } else { 0.9 }), rr_ - 0.5, 1.0);
                    }
                } else {
                    if quente(&ab) {
                        fill(ab, col(0.0, 0.0, 0.0, if e { 0.15 } else { 0.04 }), rr_);
                    }
                    if i + 1 != atual && i + 1 < n {
                        fill(rf(ab.right + 0.5, ab.top + 6.0, ab.right + 1.0, ab.bottom - 6.0), col(0.0, 0.0, 0.0, if e { 0.4 } else { 0.12 }), 0.0);
                    }
                }
                conteudo_aba(i, ab, fundo, i == atual);
            }
        }
    }
}
/// as posições das abas na barra: as fixadas são quadradinhas (só o ícone), as outras dividem o resto
fn posicoes_abas(x0: f32, x1: f32) -> Vec<(f32, f32)> {
    let n = a().abas.len();
    let fix = a().abas.iter().filter(|t| t.fixada).count();
    const W_FIX: f32 = 42.0;
    let resto = ((x1 - x0) - fix as f32 * W_FIX).max(0.0);
    let w_comum = if n > fix { resto / (n - fix) as f32 } else { 0.0 };
    let mut x = x0;
    a().abas
        .iter()
        .map(|t| {
            let w_ = if t.fixada { W_FIX } else { w_comum };
            let r = (x, w_);
            x += w_;
            r
        })
        .collect()
}

/// o alto-falante (aba tocando som; riscado quando muda): clicar deixa muda
fn alto_falante(r: RectF, i: usize, c: Cor) {
    let mudo = a().abas[i].mudo;
    if quente(&r) {
        fill(inflate(r, -1.0), col(c.r, c.g, c.b, 0.12), 4.0);
    }
    glifo(if mudo { "\u{E74F}" } else { "\u{E767}" }, "i11", r, if mudo { col(c.r, c.g, c.b, 0.6) } else { azul() });
    hit(r, Acao::Som(i));
}

fn conteudo_aba(i: usize, ab: RectF, fundo: Cor, ativa: bool) {
    if a().abas[i].fixada {
        // fixada: só o ícone do site, centrado
        let (url, id) = (a().abas[i].url.clone(), a().abas[i].id);
        let cy = (ab.top + ab.bottom) / 2.0;
        let cx = (ab.left + ab.right) / 2.0;
        let ic = rf(cx - 8.0, cy - 8.0, cx + 8.0, cy + 8.0);
        if let Some(b) = icone_do_site(&url, Some(id)) {
            desenha_bmp(&b, ic, if ativa { 1.0 } else { 0.85 });
        } else {
            let d = dados::dominio(&url);
            let letra: String = d.trim_start_matches("www.").chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            fill(ic, mistura(fundo, tinta(fundo), 0.35), 4.0);
            text(&letra, tf("abaB"), ic, fundo);
        }
        if a().abas[i].som || a().abas[i].mudo {
            fill(rf(ab.right - 9.0, ab.top + 4.0, ab.right - 4.0, ab.top + 9.0), azul(), 2.5);
        }
        hit(ab, Acao::Aba(i));
        return;
    }
    let tb = &a().abas[i];
    let (url, id) = (tb.url.clone(), tb.id);
    let titulo = if tb.inicio { t("Start Page") } else if tb.titulo.is_empty() { dados::dominio(&tb.url) } else { tb.titulo.clone() };
    let mut tc = tinta(fundo);
    if !ativa {
        tc.a = 0.75;
    }
    let f = tf(if ativa { "abaB" } else { "aba" });
    let tw = text_w(f, &titulo).min(ab.right - ab.left - 56.0);
    let cx = (ab.left + ab.right) / 2.0;
    let ic = rf(cx - tw / 2.0 - 22.0, (ab.top + ab.bottom) / 2.0 - 8.0, cx - tw / 2.0 - 6.0, (ab.top + ab.bottom) / 2.0 + 8.0);
    if ab.right - ab.left > 70.0 {
        if let Some(b) = icone_do_site(&url, Some(id)) {
            desenha_bmp(&b, ic, 1.0);
        } else if !a().abas[i].inicio {
            glifo("\u{E774}", "i12", ic, tinta2(fundo));
        }
    }
    text(&titulo, f, rf(ab.left + 26.0, ab.top, ab.right - 26.0, ab.bottom), tc);
    hit(ab, Acao::Aba(i));
    if (a().abas[i].som || a().abas[i].mudo) && ab.right - ab.left > 70.0 {
        let cy = (ab.top + ab.bottom) / 2.0;
        alto_falante(rf(ab.right - 24.0, cy - 8.0, ab.right - 6.0, cy + 8.0), i, tinta(fundo));
    }
    // o x de fechar aparece no hover, à esquerda (como no Safari)
    if quente(&ab) || (ativa && a().abas.len() > 1 && !liquid()) {
        let x = rf(ab.left + 6.0, (ab.top + ab.bottom) / 2.0 - 8.0, ab.left + 22.0, (ab.top + ab.bottom) / 2.0 + 8.0);
        if quente(&ab) {
            if quente(&x) {
                fill(x, col(0.0, 0.0, 0.0, if luminancia(fundo) < 0.5 { 0.0 } else { 0.08 }), 4.0);
            }
            glifo("\u{E711}", "i11", x, tinta2(fundo));
            hit(x, Acao::FecharAba(i));
        }
    }
}

fn barra_favoritos(l: &Layout) {
    let r = l.favs;
    if r.bottom <= r.top {
        return;
    }
    let fundo = cor_barra();
    fill(r, fundo, 0.0);
    fill(rf(r.left, r.bottom - 0.5, r.right, r.bottom), col(0.0, 0.0, 0.0, 0.1), 0.0);
    let mut x = r.left + 12.0;
    let favs = a().favoritos.clone();
    for (i, f) in favs.iter().enumerate() {
        let tw = text_w(tf("aba"), &f.titulo).min(150.0) + 16.0;
        if x + tw > r.right - 8.0 {
            break;
        }
        let b = rf(x, r.top + 3.0, x + tw, r.bottom - 4.0);
        if quente(&b) {
            fill(b, col(0.0, 0.0, 0.0, 0.07), 5.0);
        }
        text(&f.titulo, tf("aba"), b, tinta(fundo));
        hit(b, Acao::Link(4, i));
        x += tw + 4.0;
    }
}

/// numa página de extensão da Chrome Web Store: "Esta extensão funciona no Safari. [Adicionar ao Safari]"
fn faixa_loja(l: &Layout) {
    let r = l.loja;
    if r.bottom <= r.top {
        return;
    }
    let fundo = cor_barra();
    let e = luminancia(fundo) < 0.5;
    fill(r, if e { rgb(40, 52, 72, 1.0) } else { rgb(232, 241, 254, 1.0) }, 0.0);
    fill(rf(r.left, r.bottom - 0.5, r.right, r.bottom), col(0.0, 0.0, 0.0, 0.14), 0.0);
    let id = crate::extensoes::id_da_loja(&a().cur().url).unwrap_or_default();
    let instalada = crate::extensoes::ids_instalados().contains(&id);
    let baixando = a().instalando.contains(&id);
    let tc = texto_c();
    glifo("\u{EA86}", "i16", rf(r.left + 14.0, r.top, r.left + 40.0, r.bottom), azul());
    let msg = if !a().aviso_ext.is_empty() {
        a().aviso_ext.clone()
    } else if instalada {
        t("This extension is installed in Safari.")
    } else {
        t("This Chrome extension also works in Safari.")
    };
    text(&msg, tf("corpo"), rf(r.left + 46.0, r.top, r.right - 200.0, r.bottom), tc);
    let rot = if baixando { t("Adding…") } else if instalada { t("Manage…") } else { t("Add to Safari") };
    let tw = text_w(tf("corpoC"), &rot) + 28.0;
    let b = rf(r.right - 14.0 - tw, r.top + 8.0, r.right - 14.0, r.bottom - 8.0);
    let rad = if liquid() { (b.bottom - b.top) / 2.0 } else { 6.0 };
    fill(b, if baixando { col(0.0, 0.0, 0.0, 0.15) } else if instalada { if e { rgb(70, 70, 74, 1.0) } else { rgb(255, 255, 255, 1.0) } } else { azul() }, rad);
    text(&rot, tf("corpoC"), b, if instalada || baixando { tc } else { rgb(255, 255, 255, 1.0) });
    if !baixando {
        hit(b, if instalada { Acao::Ajuste(27) } else { Acao::InstalarExt });
    }
}

fn barra_busca(l: &Layout) {
    let r = l.busca;
    if r.bottom <= r.top {
        return;
    }
    let fundo = cor_barra();
    let e = luminancia(fundo) < 0.5;
    fill(r, mistura(fundo, rgb(0, 0, 0, 1.0), if e { 0.15 } else { 0.03 }), 0.0);
    fill(rf(r.left, r.bottom - 0.5, r.right, r.bottom), col(0.0, 0.0, 0.0, 0.14), 0.0);
    let tc = tinta(fundo);
    let fim = rf(r.right - 70.0, r.top + 5.0, r.right - 12.0, r.bottom - 5.0);
    fill(fim, if e { col(1.0, 1.0, 1.0, 0.12) } else { col(1.0, 1.0, 1.0, 1.0) }, if liquid() { 12.0 } else { 5.0 });
    stroke_rect(fim, col(0.0, 0.0, 0.0, 0.12), if liquid() { 12.0 } else { 5.0 }, 0.5);
    text(&t("Done"), tf("corpoC"), fim, tc);
    hit(fim, Acao::BuscaFim);
    let campo = rf(fim.left - 250.0, r.top + 5.0, fim.left - 10.0, r.bottom - 5.0);
    let rad = if liquid() { 12.0 } else { 6.0 };
    fill(campo, if e { col(1.0, 1.0, 1.0, 0.1) } else { rgb(255, 255, 255, 1.0) }, rad);
    stroke_rect(campo, azul(), rad, 2.0);
    *RET_BUSCA.get() = campo;
    *COR_CAMPO.get() = if e { mistura(fundo, rgb(255, 255, 255, 1.0), 0.1) } else { rgb(255, 255, 255, 1.0) };
    icone_lupa(rf(campo.left + 4.0, campo.top, campo.left + 24.0, campo.bottom), tinta2(fundo));
    hit(campo, Acao::BuscaCampo);
    let (texto, total, atual) = a().busca.as_ref().map(|b| (b.texto.clone(), b.total, b.atual)).unwrap_or_default();
    if app2d::s().field.h.0.is_null() {
        text(&texto, tf("corpo"), rf(campo.left + 26.0, campo.top, campo.right - 80.0, campo.bottom), tc);
    }
    let cont = if texto.is_empty() { String::new() } else if total == 0 { t("Not Found") } else { format!("{} {} {}", atual.max(1), t("of"), total) };
    text(&cont, tf("corpoR"), rf(campo.right - 110.0, campo.top, campo.right - 8.0, campo.bottom), tinta2(fundo));
    let prox = rf(campo.left - 30.0, r.top + 5.0, campo.left - 6.0, r.bottom - 5.0);
    let ant = rf(prox.left - 26.0, r.top + 5.0, prox.left - 2.0, r.bottom - 5.0);
    botao(ant, Acao::BuscaAnterior, "", "i12", fundo, true);
    chevron(ant, tc, 0, 0.8);
    botao(prox, Acao::BuscaProxima, "", "i12", fundo, true);
    chevron(prox, tc, 1, 0.8);
}

// ------------------------------------------------------------------ barra lateral
fn lateral(l: &Layout) {
    let r = l.lateral;
    if r.right <= r.left {
        if vidro_ativo() {
            comum::tahoe::set_panel(a().hwnd, rf(0.0, 0.0, 0.0, 0.0), 0.0);
        }
        return;
    }
    let e = crate::escuro();
    let fundo_l = if liquid() {
        if e { rgb(44, 44, 46, 1.0) } else { rgb(246, 246, 247, 1.0) }
    } else {
        tinted(if e { rgb(40, 40, 42, 1.0) } else { rgb(232, 232, 232, 1.0) })
    };
    let vidro = vidro_ativo();
    if vidro {
        // o painel de vidro de baixo (tahoe::frame) aparece pelo furo, no mesmo canto
        let rad = if liquid() { 18.0 } else { 0.0 };
        comum::tahoe::set_panel(a().hwnd, r, rad);
    }
    if liquid() {
        let rad = if a().tema == Tema::Golden { 16.0 } else { 18.0 };
        sombra(r, rad, 1.6);
        if vidro {
            furar(r, rad);
        } else {
            fill(r, fundo_l, rad);
        }
        stroke_rect(r, if e { col(1.0, 1.0, 1.0, 0.1) } else { col(0.0, 0.0, 0.0, 0.08) }, rad, 0.5);
        if a().tema == Tema::Tahoe {
            stroke_rect(inflate(r, -0.75), col(1.0, 1.0, 1.0, if e { 0.12 } else { 0.85 }), rad - 0.75, 1.0);
        }
        semaforos(25.75, 0.0);
    } else {
        if vidro {
            furar(r, 0.0);
        } else {
            fill(r, fundo_l, 0.0);
        }
        fill(rf(r.right - 1.0, 0.0, r.right, r.bottom), col(0.0, 0.0, 0.0, if e { 0.5 } else { 0.1 }), 0.0);
        semaforos(26.0, 0.0);
    }
    // botões no alto da lateral (barra lateral e grupos)
    let tc = texto_c();
    let topo = if liquid() { rf(r.right - 72.0, 12.0, r.right - 8.0, 40.0) } else { rf(r.right - 66.0, 12.0, r.right - 8.0, 40.0) };
    let bl = rf(topo.left, topo.top, topo.left + 34.0, topo.bottom);
    botao(bl, Acao::Lateral, "", "i16", fundo_l, true);
    icone_lateral(bl, tc);
    let bg = rf(bl.right, topo.top, topo.right, topo.bottom);
    botao(bg, Acao::Grupos, "", "i12", fundo_l, true);
    chevron(bg, tc, 2, 0.9);
    // seções
    let x0 = r.left + 10.0;
    let x1 = r.right - 10.0;
    let mut y = BARRA + 6.0;
    let linha_h = 28.0;
    let rad_sel = if liquid() { 8.0 } else { 6.0 };
    let sel = |rr: RectF| fill(rr, if e { col(1.0, 1.0, 1.0, 0.1) } else { col(0.0, 0.0, 0.0, 0.08) }, rad_sel);
    // perfil (ou janela privada)
    let pr = rf(x0, y, x1, y + linha_h);
    if quente(&pr) {
        sel(pr);
    }
    glifo(if a().privado { "\u{ED1A}" } else { "\u{E77B}" }, "i14", rf(pr.left + 4.0, pr.top, pr.left + 26.0, pr.bottom), azul());
    text(&if a().privado { t("Private") } else { a().perfil.clone() }, tf("corpoB"), rf(pr.left + 32.0, pr.top, pr.right - 24.0, pr.bottom), tc);
    chevron(rf(pr.right - 22.0, pr.top, pr.right - 4.0, pr.bottom), cinza_c(), 2, 0.7);
    hit(pr, Acao::Perfil);
    y += linha_h + 10.0;
    let secoes = [(Secao::Abas, if a().abas.len() == 1 { t("1 Tab") } else { format!("{} {}", a().abas.len(), t("Tabs")) }, "\u{E8A5}"), (Secao::Favoritos, t("Bookmarks"), "\u{E8A4}"), (Secao::Leitura, t("Reading List"), "\u{E7BC}"), (Secao::Historico, t("History"), "\u{E81C}")];
    for (s, nome, g) in secoes {
        let rr_ = rf(x0, y, x1, y + linha_h);
        let ativa = a().secao == s;
        if quente(&rr_) && !ativa {
            sel(rr_);
        }
        chevron(rf(rr_.left, rr_.top, rr_.left + 14.0, rr_.bottom), cinza_c(), if ativa { 2 } else { 1 }, 0.6);
        glifo(g, "i14", rf(rr_.left + 14.0, rr_.top, rr_.left + 36.0, rr_.bottom), azul());
        text(&nome, tf("lat"), rf(rr_.left + 42.0, rr_.top, rr_.right - 6.0, rr_.bottom), tc);
        hit(rr_, Acao::Secao(s));
        y += linha_h;
        if !ativa {
            continue;
        }
        // itens da seção
        let itens: Vec<(String, String, Acao, bool)> = match s {
            Secao::Abas => a().abas.iter().enumerate().map(|(i, tb)| (if tb.inicio { t("Start Page") } else if tb.titulo.is_empty() { dados::dominio(&tb.url) } else { tb.titulo.clone() }, tb.url.clone(), Acao::Aba(i), i == a().atual)).collect(),
            Secao::Favoritos => a().favoritos.iter().enumerate().map(|(i, f)| (f.titulo.clone(), f.url.clone(), Acao::Link(0, i), false)).collect(),
            Secao::Leitura => a().leitura.iter().enumerate().map(|(i, f)| (if f.titulo.is_empty() { dados::dominio(&f.url) } else { f.titulo.clone() }, f.url.clone(), Acao::Link(2, i), false)).collect(),
            Secao::Historico => a().historico.iter().take(40).enumerate().map(|(i, f)| (if f.titulo.is_empty() { dados::dominio(&f.url) } else { f.titulo.clone() }, f.url.clone(), Acao::Link(3, i), false)).collect(),
        };
        if itens.is_empty() {
            text(&t("No Items"), tf("lat"), rf(x0 + 42.0, y, x1, y + linha_h), cinza_c());
            y += linha_h;
        }
        for (titulo, url, ac, sel_) in itens {
            if y > r.bottom - linha_h {
                break;
            }
            let ir = rf(x0, y, x1, y + linha_h);
            if sel_ {
                fill(ir, if e { col(1.0, 1.0, 1.0, 0.14) } else { col(0.0, 0.0, 0.0, 0.1) }, rad_sel);
            } else if quente(&ir) {
                sel(ir);
            }
            let ic = rf(ir.left + 24.0, ir.top + 6.0, ir.left + 40.0, ir.top + 22.0);
            let id = if let Acao::Aba(i) = ac { a().abas.get(i).map(|t| t.id) } else { None };
            if let Some(b) = icone_do_site(&url, id) {
                desenha_bmp(&b, ic, 1.0);
            } else {
                glifo("\u{E774}", "i12", ic, cinza_c());
            }
            text(&titulo, tf("lat"), rf(ir.left + 46.0, ir.top, ir.right - 6.0, ir.bottom), tc);
            hit(ir, ac);
            y += linha_h;
        }
        y += 4.0;
    }
}

// ------------------------------------------------------------------ Página Inicial
fn tile(r: RectF, titulo: &str, url: &str, ac: Acao) {
    let e = crate::escuro();
    let rad = if a().tema == Tema::Golden { 15.0 } else { 14.0 };
    let hot = quente(&rf(r.left, r.top, r.right, r.bottom + 30.0));
    sombra(r, rad, if hot { 1.6 } else { 0.8 });
    if let Some(b) = icone_do_site(url, None) {
        fill(r, if e { rgb(58, 58, 60, 1.0) } else { rgb(255, 255, 255, 1.0) }, rad);
        let p = centro(&r);
        desenha_bmp(&b, rf(p.x - 16.0, p.y - 16.0, p.x + 16.0, p.y + 16.0), 1.0);
    } else {
        // monograma colorido, como o Safari faz para sites sem ícone grande
        let d = dados::dominio(url);
        let h = chave_dom(&d);
        const CORES: [(i32, i32, i32); 8] = [(255, 101, 0), (245, 166, 0), (98, 44, 213), (0, 122, 255), (52, 199, 89), (255, 45, 85), (88, 86, 214), (90, 200, 250)];
        let c = CORES[(h % 8) as usize];
        fill(r, rgb(c.0, c.1, c.2, 1.0), rad);
        let letra: String = titulo.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "•".into());
        text(&letra, tf("mono"), r, rgb(255, 255, 255, 1.0));
    }
    if hot {
        fill(r, col(0.0, 0.0, 0.0, 0.05), rad);
    }
    text(titulo, tf("rotulo"), rf(r.left - 12.0, r.bottom + 6.0, r.right + 12.0, r.bottom + 26.0), texto_c());
    hit(rf(r.left - 8.0, r.top, r.right + 8.0, r.bottom + 26.0), ac);
}

fn pagina_inicial(p: RectF) {
    let e = crate::escuro();
    fill(p, fundo_pagina(), 0.0);
    push_clip(p);
    let col_w = (p.right - p.left - 80.0).min(726.0);
    let x0 = (p.left + p.right) / 2.0 - col_w / 2.0;
    let mut y = p.top + 48.0 - a().rolagem;
    let y_ini = y;
    let tile_w = if a().tema == Tema::Golden { 68.0 } else { 64.0 };
    let passo = 93.0;
    let por_linha = (((col_w + passo - tile_w) / passo).floor() as usize).max(1);
    let secao = |y: &mut f32, nome: &str| {
        text(nome, tf("secao"), rf(x0, *y, x0 + col_w, *y + 30.0), texto_c());
        *y += 44.0;
    };
    // Favoritos
    let favs = a().favoritos.clone();
    if !favs.is_empty() {
        secao(&mut y, &t("Favorites"));
        for (i, f) in favs.iter().enumerate() {
            let (cx, ly) = ((i % por_linha) as f32, (i / por_linha) as f32);
            let r = rf(x0 + cx * passo, y + ly * 131.0, x0 + cx * passo + tile_w, y + ly * 131.0 + tile_w);
            tile(r, &f.titulo, &f.url, Acao::Link(0, i));
        }
        y += ((favs.len() + por_linha - 1) / por_linha) as f32 * 131.0 + 20.0;
    }
    // Visitados com Frequência
    if a().ajustes.inicial_frequentes && !a().privado {
        if a().historico.is_empty() {
            a().historico = dados::historico();
        }
        let fr = dados::frequentes(&a().historico, por_linha);
        let fr: Vec<dados::Link> = fr.into_iter().filter(|l| !favs.iter().any(|f| dados::dominio(&f.url) == dados::dominio(&l.url))).collect();
        if !fr.is_empty() {
            secao(&mut y, &t("Frequently Visited"));
            for (i, f) in fr.iter().enumerate() {
                let r = rf(x0 + i as f32 * passo, y, x0 + i as f32 * passo + tile_w, y + tile_w);
                let nome = if f.titulo.is_empty() { dados::dominio(&f.url) } else { f.titulo.clone() };
                tile(r, &nome, &f.url, Acao::Link(1, i));
            }
            y += 131.0 + 20.0;
        }
    }
    // Relatório de Privacidade
    if a().ajustes.inicial_privacidade {
        secao(&mut y, &t("Privacy Report"));
        let (total, por, sites) = dados::privacidade();
        let c = rf(x0, y, x0 + col_w, y + 92.0);
        fill(c, if e { rgb(44, 44, 46, 1.0) } else { rgb(250, 250, 250, 1.0) }, if liquid() { 22.0 } else { 14.0 });
        let esc = rf(c.left + 20.0, c.top + 18.0, c.left + 76.0, c.bottom - 18.0);
        // o escudo com o número
        glifo("\u{EA18}", "i32", esc, rgb(110, 110, 115, 1.0));
        text(&total.to_string(), tf("titulo"), rf(esc.right + 6.0, c.top + 16.0, esc.right + 100.0, c.top + 48.0), texto_c());
        let frase = if total == 0 {
            t("Safari has not prevented any trackers from profiling you in the last 30 days.")
        } else {
            format!("{} {} {}", t("In the last 30 days, Safari has prevented"), total, t("trackers from profiling you."))
        };
        text_opt(&frase, tf("wrap"), rf(esc.right + 6.0, c.top + 48.0, c.left + col_w * 0.62, c.bottom - 6.0), cinza_c(), D2D1_DRAW_TEXT_OPTIONS_CLIP);
        let lado = rf(c.left + col_w * 0.64, c.top + 16.0, c.right - 20.0, c.bottom - 14.0);
        text(&format!("{} {}", sites, t("websites contacted trackers")), tf("corpo"), rf(lado.left, lado.top, lado.right, lado.top + 20.0), texto_c());
        if let Some((nome, n)) = por.first() {
            text(&format!("{} {} ({})", t("Most contacted:"), nome, n), tf("peq"), rf(lado.left, lado.top + 24.0, lado.right, lado.top + 42.0), cinza_c());
        }
        y += 92.0 + 34.0;
    }
    // Lista de Leitura
    if a().ajustes.inicial_leitura && !a().leitura.is_empty() {
        secao(&mut y, &t("Reading List"));
        let n = a().leitura.len().min(6);
        let cw = (col_w - 24.0) / 3.0;
        for i in 0..n {
            let l = a().leitura[i].clone();
            let (cx, ly) = ((i % 3) as f32, (i / 3) as f32);
            let r = rf(x0 + cx * (cw + 12.0), y + ly * 84.0, x0 + cx * (cw + 12.0) + cw, y + ly * 84.0 + 72.0);
            fill(r, if e { rgb(44, 44, 46, 1.0) } else { rgb(250, 250, 250, 1.0) }, 12.0);
            if quente(&r) {
                fill(r, col(0.0, 0.0, 0.0, 0.04), 12.0);
            }
            let ic = rf(r.left + 14.0, r.top + 18.0, r.left + 50.0, r.top + 54.0);
            fill(ic, if e { rgb(70, 70, 72, 1.0) } else { rgb(236, 236, 238, 1.0) }, 8.0);
            if let Some(b) = icone_do_site(&l.url, None) {
                desenha_bmp(&b, inflate(ic, -9.0), 1.0);
            } else {
                glifo("\u{E7BC}", "i16", ic, cinza_c());
            }
            text(&if l.titulo.is_empty() { dados::dominio(&l.url) } else { l.titulo.clone() }, tf("corpoB"), rf(ic.right + 12.0, r.top + 16.0, r.right - 12.0, r.top + 36.0), texto_c());
            text(&dados::dominio(&l.url), tf("peq"), rf(ic.right + 12.0, r.top + 38.0, r.right - 12.0, r.top + 56.0), cinza_c());
            hit(r, Acao::Link(2, i));
        }
        y += ((n + 2) / 3) as f32 * 84.0 + 20.0;
    }
    if a().privado {
        let c = rf(x0, y, x0 + col_w, y + 78.0);
        fill(c, if e { rgb(44, 44, 46, 1.0) } else { rgb(250, 250, 250, 1.0) }, 14.0);
        text(&t("Private Browsing"), tf("corpoB"), rf(c.left + 20.0, c.top + 14.0, c.right - 20.0, c.top + 34.0), texto_c());
        text_opt(&t("Safari won't remember the pages you visit, your search history or your AutoFill information after you close this window."), tf("wrap"), rf(c.left + 20.0, c.top + 36.0, c.right - 20.0, c.bottom - 8.0), cinza_c(), D2D1_DRAW_TEXT_OPTIONS_CLIP);
        y += 100.0;
    }
    a().rolagem_total = (y - y_ini + 80.0 - (p.bottom - p.top - 48.0)).max(0.0);
    pop_clip();
    // o botão de personalizar no canto de baixo
    let b = match a().tema {
        Tema::Golden => rf(p.right - 18.0 - 51.0, p.bottom - 16.0 - 26.0, p.right - 18.0, p.bottom - 16.0),
        _ => rf(p.right - 16.0 - 30.0, p.bottom - 16.0 - 30.0, p.right - 16.0, p.bottom - 16.0),
    };
    let rad = (b.bottom - b.top) / 2.0;
    match a().tema {
        Tema::Golden => {
            fill(b, if quente(&b) { rgb(140, 140, 142, 1.0) } else { rgb(158, 158, 160, 1.0) }, rad);
            text(&t("Edit"), tf("corpoC"), b, rgb(255, 255, 255, 1.0));
        }
        Tema::Tahoe => {
            capsula(b, fundo_pagina());
            glifo("\u{E9E9}", "i14", b, texto_c());
        }
        Tema::Sequoia => {
            fill(b, if e { rgb(70, 70, 72, 1.0) } else { rgb(255, 255, 255, 1.0) }, rad);
            stroke_rect(b, col(0.0, 0.0, 0.0, 0.12), rad, 0.5);
            glifo("\u{E9E9}", "i14", b, texto_c());
        }
    }
    hit(b, Acao::Personalizar);
}

// ------------------------------------------------------------------ Visão Geral das Abas
fn visao_abas(p: RectF) {
    let e = crate::escuro();
    fill(p, fundo_pagina(), 0.0);
    // "Buscar nas Abas" no canto
    let bf = rf(p.right - 8.0 - 171.0, p.top + 7.0, p.right - 8.0, p.top + 7.0 + 23.0);
    fill(bf, if e { col(1.0, 1.0, 1.0, 0.08) } else { col(1.0, 1.0, 1.0, 0.9) }, 11.5);
    stroke_rect(bf, col(0.0, 0.0, 0.0, 0.12), 11.5, 0.5);
    icone_lupa(rf(bf.left + 4.0, bf.top, bf.left + 24.0, bf.bottom), cinza_c());
    text(&if a().filtro.is_empty() { t("Search Tabs") } else { a().filtro.clone() }, tf("corpo"), rf(bf.left + 26.0, bf.top, bf.right - 8.0, bf.bottom), cinza_c());
    let (cw, ch, gap, cab) = (238.0, 170.0, 19.0, 26.0);
    let area = rf(p.left + 48.0, p.top + 60.0, p.right - 48.0, p.bottom);
    let cols = (((area.right - area.left + gap) / (cw + gap)).floor() as usize).max(1);
    let total_w = cols as f32 * (cw + gap) - gap;
    let x0 = (area.left + area.right) / 2.0 - total_w / 2.0;
    push_clip(rf(p.left, p.top + 40.0, p.right, p.bottom));
    let n = a().abas.len();
    let y0 = area.top - a().rolagem;
    for i in 0..=n {
        let (cx, ly) = ((i % cols) as f32, (i / cols) as f32);
        let r = rf(x0 + cx * (cw + gap), y0 + ly * (ch + gap + 6.0), x0 + cx * (cw + gap) + cw, y0 + ly * (ch + gap + 6.0) + ch);
        if i == n {
            // cartão de nova aba
            fill(r, if e { col(1.0, 1.0, 1.0, 0.08) } else { col(0.0, 0.0, 0.0, 0.07) }, 12.0);
            let pc_ = centro(&r);
            linha(pc_.x - 14.0, pc_.y, pc_.x + 14.0, pc_.y, cinza_c(), 2.0);
            linha(pc_.x, pc_.y - 14.0, pc_.x, pc_.y + 14.0, cinza_c(), 2.0);
            hit(r, Acao::NovaAba);
            break;
        }
        let tb = &a().abas[i];
        let (id, url, inicio, mini) = (tb.id, tb.url.clone(), tb.inicio, tb.miniatura.clone());
        let titulo = if inicio { t("Start Page") } else if tb.titulo.is_empty() { dados::dominio(&tb.url) } else { tb.titulo.clone() };
        sombra(r, 12.0, if i == a().atual { 3.0 } else { 1.5 });
        fill(r, if e { rgb(50, 50, 52, 1.0) } else { rgb(255, 255, 255, 1.0) }, 12.0);
        let corpo = rf(r.left, r.top + cab, r.right, r.bottom);
        unsafe {
            if let Ok(g) = d2d().CreateRoundedRectangleGeometry(&rr(r, 12.0, 12.0)) {
                let lp = D2D1_LAYER_PARAMETERS { contentBounds: corpo, geometricMask: std::mem::ManuallyDrop::new(Some(g.cast().unwrap())), maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, maskTransform: comum::windows::Foundation::Numerics::Matrix3x2::identity(), opacity: 1.0, opacityBrush: std::mem::ManuallyDrop::new(None), layerOptions: D2D1_LAYER_OPTIONS_NONE };
                rt().PushLayer(&lp, None);
                if let Some(b) = mini.and_then(|png| bitmap((id, 1), &png)) {
                    desenha_bmp_cobre(&b, corpo);
                } else if inicio {
                    fill(corpo, fundo_pagina(), 0.0);
                    glifo("\u{E80F}", "i32", corpo, cinza_c());
                } else {
                    fill(corpo, if e { rgb(40, 40, 42, 1.0) } else { rgb(246, 246, 246, 1.0) }, 0.0);
                }
                rt().PopLayer();
            }
        }
        if i == a().atual {
            stroke_rect(inflate(r, 2.5), azul(), 14.5, 3.0);
        }
        let cabr = rf(r.left, r.top, r.right, r.top + cab);
        let ic = rf((r.left + r.right) / 2.0 - text_w(tf("aba"), &titulo).min(cw - 70.0) / 2.0 - 22.0, cabr.top + 5.0, 0.0, cabr.bottom - 5.0);
        let ic = rf(ic.left, ic.top, ic.left + 16.0, ic.bottom);
        if let Some(b) = icone_do_site(&url, Some(id)) {
            desenha_bmp(&b, ic, 1.0);
        }
        text(&titulo, tf("aba"), rf(r.left + 30.0, cabr.top, r.right - 30.0, cabr.bottom), texto_c());
        let x = rf(r.left + 6.0, cabr.top + 4.0, r.left + 24.0, cabr.bottom - 4.0);
        glifo("\u{E711}", "i11", x, cinza_c());
        hit(r, Acao::Aba(i));
        hit(x, Acao::FecharAba(i));
    }
    let linhas = (n + 1).div_ceil(cols) as f32;
    a().rolagem_total = (linhas * (ch + gap + 6.0) + 80.0 - (p.bottom - area.top)).max(0.0);
    pop_clip();
}

// ------------------------------------------------------------------ Ajustes do Safari
/// uma linha de caixa dos Ajustes: rótulo, texto menor, ícone e controles da direita para a esquerda
/// (valor "0"/"1" = interruptor; "!texto" = botão simples; outro texto = botão de menu)
struct Linha {
    rot: String,
    sub: String,
    icone: Option<(u32, Vec<u8>)>,
    ctls: Vec<(String, u8)>,
}
fn ln(rot: String, valor: String, id: u8) -> Linha {
    Linha { rot, sub: String::new(), icone: None, ctls: if valor.is_empty() { Vec::new() } else { vec![(valor, id)] } }
}

const PAINEIS: [(&str, &str); 8] = [
    ("\u{E713}", "General"),
    ("\u{E8A9}", "Tabs"),
    ("\u{E721}", "Search"),
    ("\u{E72E}", "Privacy"),
    ("\u{E77B}", "Profiles"),
    ("\u{EA86}", "Extensions"),
    ("\u{E895}", "Sync"),
    ("\u{E90F}", "Advanced"),
];

fn ajustes(p: RectF) {
    let e = crate::escuro();
    fill(p, fundo_pagina(), 0.0);
    // as abas no alto (como a barra de ícones da janela de Ajustes do Safari)
    let n = PAINEIS.len() as f32;
    let bw = 74.0;
    let x_ini = (p.left + p.right) / 2.0 - n * bw / 2.0;
    let topo = rf(p.left, p.top, p.right, p.top + 70.0);
    fill(topo, mistura(fundo_pagina(), cor_barra(), 0.5), 0.0);
    fill(rf(p.left, topo.bottom - 0.5, p.right, topo.bottom), col(0.0, 0.0, 0.0, if e { 0.5 } else { 0.1 }), 0.0);
    for (k, (g, rot)) in PAINEIS.iter().enumerate() {
        let b = rf(x_ini + k as f32 * bw, topo.top + 8.0, x_ini + (k as f32 + 1.0) * bw - 4.0, topo.bottom - 8.0);
        let sel = a().painel == k as u8;
        if sel {
            fill(b, if e { col(1.0, 1.0, 1.0, 0.12) } else { col(0.0, 0.0, 0.0, 0.07) }, 8.0);
        } else if quente(&b) {
            fill(b, if e { col(1.0, 1.0, 1.0, 0.06) } else { col(0.0, 0.0, 0.0, 0.035) }, 8.0);
        }
        let c = if sel { azul() } else { cinza_c() };
        glifo(g, "i16", rf(b.left, b.top + 2.0, b.right, b.top + 28.0), c);
        text(&t(rot), tf("peqC"), rf(b.left - 4.0, b.top + 28.0, b.right + 4.0, b.bottom), if sel { azul() } else { texto_c() });
        hit(b, Acao::PainelAjustes(k as u8));
    }
    let corpo = rf(p.left, topo.bottom, p.right, p.bottom);
    push_clip(corpo);
    let w_ = (corpo.right - corpo.left - 60.0).min(640.0);
    let x0 = (corpo.left + corpo.right) / 2.0 - w_ / 2.0;
    let mut y = corpo.top + 24.0 - a().rolagem;
    let y_ini = y;
    let rad = if liquid() { 12.0 } else { 9.0 };
    let caixa = |y: &mut f32, titulo: &str, linhas: &[Linha]| {
        if !titulo.is_empty() {
            text(titulo, tf("corpoB"), rf(x0 + 4.0, *y, x0 + w_, *y + 20.0), texto_c());
            *y += 26.0;
        }
        let alt = |l: &Linha| if l.sub.is_empty() { 40.0 } else { 50.0 };
        let h: f32 = linhas.iter().map(alt).sum();
        let c = rf(x0, *y, x0 + w_, *y + h);
        fill(c, if e { rgb(44, 44, 46, 1.0) } else { rgb(255, 255, 255, 1.0) }, rad);
        stroke_rect(c, col(0.0, 0.0, 0.0, if e { 0.3 } else { 0.07 }), rad, 0.5);
        let mut ly = c.top;
        for (k, l) in linhas.iter().enumerate() {
            let lr = rf(c.left, ly, c.right, ly + alt(l));
            ly = lr.bottom;
            if k > 0 {
                fill(rf(lr.left + 14.0, lr.top, lr.right - 14.0, lr.top + 0.5), col(0.0, 0.0, 0.0, if e { 0.4 } else { 0.08 }), 0.0);
            }
            let mut tx = lr.left + 14.0;
            if let Some((chave, png)) = &l.icone {
                let ic = rf(tx, (lr.top + lr.bottom) / 2.0 - 12.0, tx + 24.0, (lr.top + lr.bottom) / 2.0 + 12.0);
                match bitmap((*chave, 2), png) {
                    Some(b) => desenha_bmp(&b, ic, 1.0),
                    None => glifo("\u{EA86}", "i16", ic, cinza_c()),
                }
                tx += 34.0;
            }
            // controles da direita para a esquerda
            let mut cx = lr.right - 12.0;
            for (valor, id) in &l.ctls {
                let ctl_t = lr.top + (alt(l) - 24.0) / 2.0;
                if valor == "0" || valor == "1" {
                    let on = valor == "1";
                    let sw = rf(cx - 38.0, ctl_t + 1.0, cx, ctl_t + 23.0);
                    let sr = (sw.bottom - sw.top) / 2.0;
                    fill(sw, if on { azul() } else if e { rgb(80, 80, 84, 1.0) } else { rgb(225, 225, 228, 1.0) }, sr);
                    let ccx = if on { sw.right - sr } else { sw.left + sr };
                    circle(pt(ccx, (sw.top + sw.bottom) / 2.0), sr - 2.0, rgb(255, 255, 255, 1.0), true, 0.0);
                    hit(sw, Acao::Ajuste(*id));
                    cx = sw.left - 12.0;
                } else {
                    let simples = valor.starts_with('!');
                    let rot = valor.trim_start_matches('!');
                    let tw = text_w(tf("corpo"), rot) + if simples { 24.0 } else { 34.0 };
                    let b = rf(cx - tw, ctl_t, cx, ctl_t + 24.0);
                    let rb = if liquid() { 12.0 } else { 6.0 };
                    fill(b, if e { rgb(70, 70, 74, 1.0) } else { rgb(244, 244, 246, 1.0) }, rb);
                    stroke_rect(b, col(0.0, 0.0, 0.0, 0.1), rb, 0.5);
                    if quente(&b) {
                        fill(b, col(0.0, 0.0, 0.0, 0.05), rb);
                    }
                    if simples {
                        text(rot, tf("corpoC"), b, texto_c());
                    } else {
                        text(rot, tf("corpo"), rf(b.left + 10.0, b.top, b.right - 20.0, b.bottom), texto_c());
                        chevron(rf(b.right - 20.0, b.top, b.right - 6.0, b.bottom), cinza_c(), 2, 0.6);
                    }
                    hit(b, Acao::Ajuste(*id));
                    cx = b.left - 8.0;
                }
            }
            if l.sub.is_empty() {
                text(&l.rot, tf("corpo"), rf(tx, lr.top, cx - 8.0, lr.bottom), texto_c());
            } else {
                text(&l.rot, tf("corpo"), rf(tx, lr.top + 7.0, cx - 8.0, lr.top + 27.0), texto_c());
                text(&l.sub, tf("peq"), rf(tx, lr.top + 26.0, cx - 8.0, lr.bottom - 6.0), cinza_c());
            }
        }
        *y += h + 26.0;
    };
    let nota = |y: &mut f32, s: &str| {
        let alt = 18.0 * ((text_w(tf("wrap"), s) / (w_ - 8.0)).ceil().max(1.0));
        text(s, tf("wrap"), rf(x0 + 4.0, *y - 16.0, x0 + w_ - 4.0, *y - 16.0 + alt), cinza_c());
        *y += alt;
    };
    let aj = a().ajustes.clone();
    let b = |x: bool| if x { "1".to_string() } else { "0".to_string() };
    match a().painel {
        0 => {
            let padrao_txt = if crate::padrao::eh_padrao() { t("Safari is your default web browser.") } else { t("Safari is not your default web browser.") };
            caixa(
                &mut y,
                &t("General"),
                &[
                    ln(padrao_txt, if crate::padrao::eh_padrao() { String::new() } else { t("Set Default…") }, 10),
                    ln(t("Safari opens with"), if aj.abrir_com == "sessao" { t("All windows from last session") } else { t("A new window") }, 13),
                    ln(t("Profile"), a().perfil.clone(), 11),
                ],
            );
        }
        1 => {
            caixa(
                &mut y,
                &t("Tabs"),
                &[
                    ln(t("Tab layout"), if aj.layout == "compacto" { t("Compact") } else { t("Separate") }, 1),
                    ln(t("Always show tab bar"), b(aj.sempre_barra_abas), 2),
                    ln(t("Show color in tab bar"), b(aj.cor_na_barra), 3),
                    ln(t("Show Favorites Bar"), b(aj.barra_favoritos), 5),
                ],
            );
            caixa(&mut y, &t("Start Page"), &[ln(t("Frequently Visited"), b(aj.inicial_frequentes), 6), ln(t("Privacy Report"), b(aj.inicial_privacidade), 7), ln(t("Reading List"), b(aj.inicial_leitura), 8)]);
        }
        2 => {
            caixa(&mut y, &t("Search"), &[ln(t("Search engine"), dados::nome_motor(&aj.motor).to_string(), 0), ln(t("Show suggestions while typing"), b(aj.sugestoes), 14)]);
        }
        3 => {
            caixa(&mut y, &t("Privacy"), &[ln(t("Prevent cross-site tracking"), b(aj.bloquear_rastreadores), 4), ln(t("Clear History and Website Data"), t("Clear History…"), 12)]);
        }
        4 => {
            let perfis = dados::perfis();
            let mut v: Vec<Linha> = perfis
                .iter()
                .enumerate()
                .take(20)
                .map(|(i, nome)| {
                    let atual = *nome == a().perfil;
                    Linha { rot: nome.clone(), sub: if atual { t("This window") } else { String::new() }, icone: None, ctls: if atual { Vec::new() } else { vec![(format!("!{}", t("Open")), 200 + i as u8)] } }
                })
                .collect();
            v.push(ln(t("New Profile"), format!("!{}", t("New Profile…")), 15));
            caixa(&mut y, &t("Profiles"), &v);
            // importar do Chrome: cada perfil dele vira um perfil do Safari (ou entra neste)
            let cp = a().chrome_perfis.clone();
            let linhas: Vec<Linha> = if !crate::chrome::instalado() {
                vec![ln(t("Google Chrome isn't installed on this PC."), String::new(), 0)]
            } else if cp.is_empty() {
                vec![ln(t("No Chrome profiles found."), String::new(), 0)]
            } else {
                cp.iter().enumerate().take(19).map(|(i, c)| Linha { rot: c.nome.clone(), sub: c.email.clone(), icone: None, ctls: vec![(t("Import…"), 180 + i as u8)] }).collect()
            };
            caixa(&mut y, &t("Import from Google Chrome"), &linhas);
            if !a().aviso_import.is_empty() {
                let s_ = format!("{} {}", t("Imported:"), a().aviso_import);
                nota(&mut y, &s_);
            }
            nota(&mut y, &t("Bookmarks, history and extensions come over. Passwords and cookies stay in Chrome: Chrome encrypts them so that only Chrome can read them."));
        }
        5 => {
            let mut v: Vec<Linha> = a()
                .extensoes
                .iter()
                .enumerate()
                .take(40)
                .map(|(i, x)| Linha {
                    rot: x.nome.clone(),
                    sub: if x.versao.is_empty() { String::new() } else { format!("{} {}", t("Version"), x.versao) },
                    icone: Some((chave_dom(&x.id), x.icone.clone().unwrap_or_default())),
                    ctls: vec![
                        (if x.ativa { "1".into() } else { "0".into() }, 100 + i as u8),
                        (format!("!{}", t("Remove")), 140 + i as u8),
                        (format!("!{}", if dados::extensoes_ocultas().contains(&x.id) { t("Show in Toolbar") } else { t("Hide in Toolbar") }), (220 + i).min(255) as u8),
                    ],
                })
                .collect();
            if v.is_empty() {
                v.push(ln(if a().privado { t("Extensions are off in Private Browsing.") } else { t("No extensions installed.") }, String::new(), 0));
            }
            caixa(&mut y, &t("Extensions"), &v);
            if !a().aviso_ext.is_empty() {
                let s_ = a().aviso_ext.clone();
                nota(&mut y, &s_);
            }
            caixa(
                &mut y,
                "",
                &[
                    ln(t("Get extensions from the Chrome Web Store"), format!("!{}", t("Open Store")), 16),
                    ln(t("Import extensions from Google Chrome"), format!("!{}", t("Import…")), 18),
                    ln(t("Load an extension from a folder"), format!("!{}", t("Load Unpacked…")), 17),
                ],
            );
            nota(&mut y, &t("Open an extension's page in the Chrome Web Store and click Add to Safari. Extensions with a button show it in the toolbar, next to the address field."));
        }
        6 => {
            let vin = dados::vinculo();
            let ligado = !vin.pasta.is_empty();
            let quando = if vin.ultimo > 0 { format!("{} {}", t("Last synced:"), data_de(vin.ultimo)) } else { String::new() };
            caixa(
                &mut y,
                &t("Sync with Google Chrome"),
                &[
                    Linha { rot: t("Chrome profile"), sub: quando, icone: None, ctls: vec![(if ligado { vin.nome.clone() } else { t("None") }, 19)] },
                    ln(t("Bookmarks"), b(vin.favoritos), 20),
                    ln(t("History"), b(vin.historico), 21),
                    ln(t("Extensions"), b(vin.extensoes), 22),
                    ln(t("Sync now"), if ligado { format!("!{}", t("Sync Now")) } else { String::new() }, 23),
                ],
            );
            if !a().aviso_import.is_empty() {
                let s_ = format!("{} {}", t("Synced:"), a().aviso_import);
                nota(&mut y, &s_);
            }
            nota(&mut y, &t("Safari brings what's new in the linked Chrome profile every time it opens: bookmarks, sites visited and extensions. Nothing is deleted and nothing is sent back to Chrome. Passwords and cookies stay in Chrome."));
        }
        _ => {
            let zoom = format!("{}%", (aj.zoom * 100.0).round() as i32);
            caixa(
                &mut y,
                &t("Advanced"),
                &[
                    ln(t("Show full website address"), b(aj.endereco_completo), 24),
                    ln(t("Default page zoom"), zoom, 25),
                    ln(t("Show features for web developers"), b(aj.menu_develop), 26),
                ],
            );
        }
    }
    a().rolagem_total = (y - y_ini + 40.0 - (corpo.bottom - corpo.top)).max(0.0);
    pop_clip();
}

pub fn mudar_ajuste(k: u8, r: RectF) {
    let aj = &mut a().ajustes;
    match k {
        0 => {
            let atual = aj.motor.clone();
            let itens: Vec<Item> = dados::MOTORES.iter().enumerate().map(|(i, m)| Item::new(m.1, i as i32 + 1).checked(m.0 == atual)).collect();
            let id = menu_em(r, &itens);
            if id > 0 {
                a().ajustes.motor = dados::MOTORES[(id - 1) as usize].0.into();
            }
        }
        1 => {
            let c = aj.layout == "compacto";
            let id = menu_em(r, &[Item::new(t("Separate"), 1).checked(!c), Item::new(t("Compact"), 2).checked(c)]);
            if id > 0 {
                a().ajustes.layout = if id == 2 { "compacto".into() } else { "separado".into() };
            }
        }
        2 => aj.sempre_barra_abas = !aj.sempre_barra_abas,
        3 => aj.cor_na_barra = !aj.cor_na_barra,
        4 => aj.bloquear_rastreadores = !aj.bloquear_rastreadores,
        5 => aj.barra_favoritos = !aj.barra_favoritos,
        6 => aj.inicial_frequentes = !aj.inicial_frequentes,
        7 => aj.inicial_privacidade = !aj.inicial_privacidade,
        8 => aj.inicial_leitura = !aj.inicial_leitura,
        10 => crate::padrao::tornar_padrao(),
        11 => menu_perfis(r),
        12 => crate::comando(cmd::LIMPAR_HIST),
        13 => {
            let s_ = aj.abrir_com == "sessao";
            let id = menu_em(r, &[Item::new(t("A new window"), 1).checked(!s_), Item::new(t("All windows from last session"), 2).checked(s_)]);
            if id > 0 {
                a().ajustes.abrir_com = if id == 2 { "sessao".into() } else { "nova".into() };
            }
        }
        14 => aj.sugestoes = !aj.sugestoes,
        15 => abrir_perfil(&novo_perfil(None)),
        16 => {
            a().vista = Vista::Pagina;
            crate::nova_aba(Some("https://chromewebstore.google.com/category/extensions"), true);
        }
        17 => crate::extensoes::carregar_de_pasta(),
        18 => {
            a().painel = 4;
            a().chrome_perfis = crate::chrome::perfis();
        }
        19 => {
            let cp = crate::chrome::perfis();
            let vin = dados::vinculo();
            let mut itens = vec![Item::new(t("None"), 1).checked(vin.pasta.is_empty()), Item::sep()];
            for (i, c) in cp.iter().enumerate() {
                itens.push(Item::new(c.nome.clone(), 10 + i as i32).checked(c.pasta == vin.pasta));
            }
            let id = menu_em(r, &itens);
            let mut v = vin.clone();
            if id == 1 {
                v.pasta.clear();
                v.nome.clear();
                dados::salvar_vinculo(&v);
            } else if id >= 10 {
                if let Some(c) = cp.get((id - 10) as usize) {
                    v.pasta = c.pasta.clone();
                    v.nome = c.nome.clone();
                    v.ultimo = 0;
                    dados::salvar_vinculo(&v);
                    crate::comando(cmd::SINCRONIZAR);
                }
            }
        }
        20 | 21 | 22 => {
            let mut v = dados::vinculo();
            match k {
                20 => v.favoritos = !v.favoritos,
                21 => v.historico = !v.historico,
                _ => v.extensoes = !v.extensoes,
            }
            dados::salvar_vinculo(&v);
        }
        23 => crate::comando(cmd::SINCRONIZAR),
        24 => aj.endereco_completo = !aj.endereco_completo,
        25 => {
            const Z: [f64; 9] = [0.5, 0.75, 0.85, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75];
            let atual = aj.zoom;
            let itens: Vec<Item> = Z.iter().enumerate().map(|(i, z)| Item::new(format!("{}%", (z * 100.0).round() as i32), i as i32 + 1).checked((z - atual).abs() < 0.01)).collect();
            let id = menu_em(r, &itens);
            if id > 0 {
                let z = Z[(id - 1) as usize];
                a().ajustes.zoom = z;
                for tb in a().abas.iter_mut() {
                    tb.zoom = z;
                    if let Some(c) = &tb.ctl {
                        unsafe {
                            let _ = c.SetZoomFactor(z);
                        }
                    }
                }
            }
        }
        26 => aj.menu_develop = !aj.menu_develop,
        27 => {
            a().vista = Vista::Ajustes;
            a().painel = 5;
        }
        100..=139 => crate::extensoes::ativar((k - 100) as usize),
        140..=179 => {
            let i = (k - 140) as usize;
            if let Some(x) = a().extensoes.get(i) {
                let q = format!("{} “{}”?", t("Remove the extension"), x.nome);
                if message_box(&q, "Safari", MB_OKCANCEL | MB_ICONQUESTION) == IDOK {
                    crate::extensoes::remover(i);
                }
            }
        }
        180..=199 => importar_chrome((k - 180) as usize, r),
        220..=255 => {
            if let Some(x) = a().extensoes.get((k - 220) as usize) {
                let mut v = dados::extensoes_ocultas();
                if v.contains(&x.id) {
                    v.retain(|y| *y != x.id);
                } else {
                    v.push(x.id.clone());
                }
                dados::salvar_extensoes_ocultas(&v);
            }
        }
        200..=219 => {
            if let Some(p) = dados::perfis().get((k - 200) as usize) {
                let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                shell_open(&exe, Some(&format!("--perfil \"{p}\"")));
            }
        }
        _ => {}
    }
    dados::salvar_ajustes(&a().ajustes);
    crate::reconstruir_menu();
    crate::posicionar();
    crate::invalidar();
}

// ------------------------------------------------------------------ Histórico
fn historico(p: RectF) {
    let e = crate::escuro();
    fill(p, fundo_pagina(), 0.0);
    push_clip(p);
    let w_ = (p.right - p.left - 60.0).min(760.0);
    let x0 = (p.left + p.right) / 2.0 - w_ / 2.0;
    let mut y = p.top + 24.0 - a().rolagem;
    let y_ini = y;
    text(&t("History"), tf("titulo"), rf(x0, y, x0 + w_ - 160.0, y + 32.0), texto_c());
    let lim = rf(x0 + w_ - 150.0, y + 4.0, x0 + w_, y + 28.0);
    fill(lim, if e { rgb(70, 70, 74, 1.0) } else { rgb(255, 255, 255, 1.0) }, if liquid() { 12.0 } else { 6.0 });
    stroke_rect(lim, col(0.0, 0.0, 0.0, 0.1), if liquid() { 12.0 } else { 6.0 }, 0.5);
    text(&t("Clear History…"), tf("corpoC"), lim, texto_c());
    hit(lim, Acao::LimparHistorico);
    y += 48.0;
    let hist = a().historico.clone();
    if hist.is_empty() {
        text(&t("No History"), tf("corpoC"), rf(x0, y + 40.0, x0 + w_, y + 70.0), cinza_c());
    }
    let mut dia_atual = i64::MIN;
    let fuso = fuso_local();
    for (i, l) in hist.iter().enumerate().take(600) {
        let dia = (l.quando + fuso).div_euclid(86400);
        if dia != dia_atual {
            dia_atual = dia;
            y += 6.0;
            let hoje = (dados::agora() + fuso).div_euclid(86400);
            let nome = if dia == hoje {
                t("Today")
            } else if dia == hoje - 1 {
                t("Yesterday")
            } else {
                data_de(l.quando + fuso)
            };
            text(&nome, tf("corpoB"), rf(x0, y, x0 + w_, y + 24.0), texto_c());
            y += 28.0;
        }
        let r = rf(x0, y, x0 + w_, y + 28.0);
        if y > p.top - 30.0 && y < p.bottom + 30.0 {
            if quente(&r) {
                fill(r, col(0.0, 0.0, 0.0, if e { 0.0 } else { 0.05 }), 6.0);
                if e {
                    fill(r, col(1.0, 1.0, 1.0, 0.08), 6.0);
                }
            }
            let hm = (l.quando + fuso).rem_euclid(86400);
            text(&format!("{:02}:{:02}", hm / 3600, hm % 3600 / 60), tf("peq"), rf(r.left + 8.0, r.top, r.left + 48.0, r.bottom), cinza_c());
            let ic = rf(r.left + 54.0, r.top + 6.0, r.left + 70.0, r.top + 22.0);
            if let Some(b) = icone_do_site(&l.url, None) {
                desenha_bmp(&b, ic, 1.0);
            } else {
                glifo("\u{E774}", "i12", ic, cinza_c());
            }
            text(&if l.titulo.is_empty() { l.url.clone() } else { l.titulo.clone() }, tf("corpo"), rf(r.left + 78.0, r.top, r.right - 200.0, r.bottom), texto_c());
            text(&dados::dominio(&l.url), tf("corpoR"), rf(r.right - 196.0, r.top, r.right - 8.0, r.bottom), cinza_c());
            hit(r, Acao::Link(3, i));
        }
        y += 28.0;
    }
    a().rolagem_total = (y - y_ini + 40.0 - (p.bottom - p.top)).max(0.0);
    pop_clip();
}
fn fuso_local() -> i64 {
    use comum::windows::Win32::System::Time::*;
    let mut tz = TIME_ZONE_INFORMATION::default();
    let r = unsafe { GetTimeZoneInformation(&mut tz) };
    let bias = tz.Bias + if r == 2 { tz.DaylightBias } else { 0 };
    -(bias as i64) * 60
}
fn data_de(s: i64) -> String {
    // dias desde 1970 -> data civil
    let z = s.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let st = comum::windows::Win32::Foundation::SYSTEMTIME { wYear: y as u16, wMonth: m as u16, wDay: d as u16, ..Default::default() };
    comum::idioma::date(&st, 1)
}

// ------------------------------------------------------------------ pintura
/// o canto da janela (pt): Sequoia ~10, Tahoe 26 (janela com barra de ferramentas), Golden Gate 16 (MEDIDAS.md)
pub fn raio_janela() -> f32 {
    match a().tema {
        Tema::Sequoia => 10.0,
        Tema::Tahoe => 26.0,
        Tema::Golden => 16.0,
    }
}
fn com_cantos() -> bool {
    !a().tela_cheia && unsafe { !comum::windows::Win32::UI::WindowsAndMessaging::IsZoomed(a().hwnd).as_bool() }
}
/// PNG -> px × px BGRA pré-multiplicado (ícones nos menus)
pub fn png_bgra(png: &[u8], px: u32) -> Option<Vec<u8>> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let st = wic.CreateStream().ok()?;
        st.InitializeFromMemory(png).ok()?;
        let dec = wic.CreateDecoderFromStream(&st, std::ptr::null(), WICDecodeMetadataCacheOnLoad).ok()?;
        let fr = dec.GetFrame(0).ok()?;
        let sc_ = wic.CreateBitmapScaler().ok()?;
        sc_.Initialize(&fr, px, px, WICBitmapInterpolationModeFant).ok()?;
        let cv = wic.CreateFormatConverter().ok()?;
        cv.Initialize(&sc_, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut buf = vec![0u8; (px * px * 4) as usize];
        cv.CopyPixels(std::ptr::null(), px * 4, &mut buf).ok()?;
        Some(buf)
    }
}

fn draw_geo(g: &ID2D1PathGeometry, c: Cor, w_: f32) {
    unsafe {
        if let Ok(b) = rt().CreateSolidColorBrush(&c, None) {
            rt().DrawGeometry(g, &b, w_, None);
        }
    }
}
fn push_geo_layer(g: &ID2D1PathGeometry) {
    unsafe {
        let Ok(layer) = rt().CreateLayer(None) else { return };
        let gm: ID2D1Geometry = match comum::windows::core::Interface::cast(g) {
            Ok(x) => x,
            Err(_) => return,
        };
        let p = D2D1_LAYER_PARAMETERS {
            contentBounds: comum::windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: -1e6, top: -1e6, right: 1e6, bottom: 1e6 },
            geometricMask: std::mem::ManuallyDrop::new(Some(gm)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: comum::windows::Foundation::Numerics::Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        rt().PushLayer(&p, &layer);
        let _ = std::mem::ManuallyDrop::into_inner(p.geometricMask);
        *CAMADA.get() = true;
    }
}
fn pop_geo_layer() {
    if std::mem::replace(CAMADA.get(), false) {
        unsafe { rt().PopLayer() };
    }
}
static CAMADA: Global<bool> = Global::new(false);

/// o fio de 1 px em volta da janela (no Mac: escuro por fora e, no escuro, um brilho claro por dentro)
fn borda_janela(l: &Layout) {
    let r = raio_janela();
    let e = crate::escuro();
    unsafe {
        if let Some(g) = comum::squircle::squircle(d2d(), rf(0.5, 0.5, l.w - 0.5, l.h - 0.5), r - 0.5) {
            draw_geo(&g, if e { col(0.0, 0.0, 0.0, 0.85) } else { col(0.0, 0.0, 0.0, 0.22) }, 1.0);
        }
        if e {
            if let Some(g) = comum::squircle::squircle(d2d(), rf(1.5, 1.5, l.w - 1.5, l.h - 1.5), r - 1.5) {
                draw_geo(&g, col(1.0, 1.0, 1.0, 0.13), 1.0);
            }
        }
    }
}

// ------------------------------------------------------------------ vidro (Liquid Glass)
// Tahoe e Sequoia: a janela desenha numa swap chain da Composição (comum::tahoe::Gfx, por baixo da página do motor) e
// o vidro desfocado do papel de parede (tahoe::frame) aparece onde a barra lateral fica transparente (set_panel),
// como no Finder e nos Ajustes. Golden Gate: a barra lateral é quase chapada (macOS 27), sem vidro.
static GFX: Global<Option<comum::tahoe::Gfx>> = Global::new(None);
static VIDRO_FALHOU: Global<bool> = Global::new(false);
fn quer_vidro() -> bool {
    !app2d::modo_foto() && a().tema != Tema::Golden && !*VIDRO_FALHOU.get()
}
pub fn vidro_ativo() -> bool {
    GFX.get().is_some() && quer_vidro()
}
/// o tamanho da swap chain segue a janela (WM_SIZE)
pub fn vidro_tamanho() {
    if let Some(g) = GFX.get().as_mut() {
        let mut r = RECT::default();
        unsafe {
            let _ = comum::windows::Win32::UI::WindowsAndMessaging::GetClientRect(a().hwnd, &mut r);
        }
        if r.right > 0 && r.bottom > 0 {
            g.resize(r.right as u32, r.bottom as u32);
        }
    }
}
/// tema mudou: liga/desliga o vidro
pub fn vidro_tema() {
    let h = a().hwnd;
    if quer_vidro() {
        if GFX.get().is_some() {
            comum::tahoe::frame(h, true);
            comum::tahoe::size(h, crate::escuro(), false);
        }
    } else if GFX.get().is_some() {
        comum::tahoe::frame(h, false);
    }
}
/// apaga (deixa transparente) uma área já pintada: ali aparece o vidro de baixo
fn furar(r: RectF, rad: f32) {
    unsafe {
        let Ok(dc) = comum::windows::core::Interface::cast::<ID2D1DeviceContext>(rt()) else { return };
        dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
        fill(r, col(0.0, 0.0, 0.0, 0.0), rad);
        dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
    }
}

pub fn pintar() {
    if quer_vidro() {
        let h = a().hwnd;
        if GFX.get().is_none() {
            match comum::tahoe::Gfx::init_below_children(h) {
                Some(g) => {
                    *GFX.get() = Some(g);
                    // o quadro do DWM na janela inteira: senão a superfície do Windows aparecia numa coluna de 1 px
                    // na borda (a "linha vazando" embaixo da barra), como o Arquivador faz com o vidro
                    unsafe {
                        let _ = comum::windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea(h, &comum::windows::Win32::UI::Controls::MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
                    }
                    comum::tahoe::frame(h, true);
                    comum::tahoe::size(h, crate::escuro(), false);
                    vidro_tamanho();
                }
                None => *VIDRO_FALHOU.get() = true,
            }
        }
        if let Some(g) = GFX.get().as_ref() {
            if let Some(dc) = g.begin(sc() * 96.0) {
                let alvo: Option<ID2D1RenderTarget> = comum::windows::core::Interface::cast(&dc).ok();
                let pincel = unsafe { dc.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 1.0), None) }.ok();
                if let (Some(alvo), Some(pincel)) = (alvo, pincel) {
                    app2d::s().rt = Some(alvo);
                    app2d::s().br = Some(pincel);
                    corpo();
                    let _ = g.end();
                    return;
                }
                let _ = g.end();
            }
        }
    }
    if !begin_paint() {
        return;
    }
    corpo();
    end_paint();
}

fn corpo() {
    a().hits.clear();
    // os cantos: fora da curva fica transparente (na janela o recorte já corta; na foto vira o canto de verdade)
    let cantos = com_cantos();
    let mascara = if cantos {
        let l0 = layout();
        clear(col(0.0, 0.0, 0.0, 0.0));
        unsafe { comum::squircle::squircle(d2d(), rf(0.0, 0.0, l0.w, l0.h), raio_janela()) }
    } else {
        None
    };
    if let Some(g) = &mascara {
        push_geo_layer(g);
    }
    if a().tema != Tema::Sequoia && !app2d::modo_foto() {
        // o tema pode ter mudado nos Ajustes do WacOS
    }
    let l = layout();
    if mascara.is_some() {
        fill(rf(0.0, 0.0, l.w, l.h), fundo_pagina(), 0.0);
    } else {
        clear(fundo_pagina());
    }
    let p = l.pagina;
    // área da página
    let pv = anim("vista");
    let escala_vista = pv < 1.0 && a().vista != Vista::Pagina;
    if escala_vista {
        let k = 0.94 + 0.06 * pv;
        let (cx, cy) = ((l.barra.left + l.w) / 2.0, (BARRA + l.h) / 2.0);
        unsafe {
            rt().SetTransform(&comum::windows::Foundation::Numerics::Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: cx * (1.0 - k), M32: cy * (1.0 - k) });
        }
    }
    match a().vista {
        Vista::VisaoAbas => visao_abas(rf(l.barra.left, BARRA, l.w, l.h)),
        Vista::Ajustes => ajustes(rf(l.barra.left, BARRA, l.w, l.h)),
        Vista::Historico => historico(rf(l.barra.left, BARRA, l.w, l.h)),
        Vista::Pagina => {
            let tb = a().cur();
            let (inicio, id, mini) = (tb.inicio, tb.id, tb.miniatura.clone());
            if inicio {
                pagina_inicial(p);
            } else if !a().sugestoes.is_empty() && !app2d::modo_foto() {
                // digitando no campo: a página vira a imagem dela (a janela-filha não deixa nada por cima)
                match mini.and_then(|png| bitmap((id, 1), &png)) {
                    Some(b) => desenha_bmp(&b, rf(p.left, p.top, p.left + unsafe { b.GetSize() }.width, p.top + unsafe { b.GetSize() }.height), 1.0),
                    None => fill(p, fundo_pagina(), 0.0),
                }
            } else if a().erro_motor {
                fill(p, fundo_pagina(), 0.0);
                text(&t("Safari can't open pages because the Microsoft Edge WebView2 Runtime isn't installed."), tf("corpoC"), rf(p.left, p.top + 80.0, p.right, p.top + 110.0), cinza_c());
            } else if app2d::modo_foto() {
                // a janela-filha do WebView2 não entra na foto: a imagem da página vem do motor (DevTools)
                if let Some(b) = mini.and_then(|png| bitmap((id, 1), &png)) {
                    desenha_bmp(&b, rf(p.left, p.top, p.left + unsafe { b.GetSize() }.width, p.top + unsafe { b.GetSize() }.height), 1.0);
                } else {
                    fill(p, rgb(255, 255, 255, 1.0), 0.0);
                }
            }
        }
    }
    if escala_vista {
        unsafe {
            rt().SetTransform(&comum::windows::Foundation::Numerics::Matrix3x2::identity());
        }
    }
    let fv = anim_suave("vista");
    if fv < 1.0 && a().vista != Vista::Pagina {
        fill(rf(l.barra.left, BARRA, l.w, l.h), col(fundo_pagina().r, fundo_pagina().g, fundo_pagina().b, 1.0 - fv), 0.0);
    }
    barra_busca(&l);
    faixa_loja(&l);
    barra_favoritos(&l);
    barra_abas(&l);
    barra(&l);
    lateral(&l);
    lista_sugestoes();
    if mascara.is_some() {
        pop_geo_layer();
        borda_janela(&l);
    }
}

/// WM_CTLCOLOREDIT: o campo de texto (endereço ou busca na página) com o fundo do campo desenhado
pub fn cor_campo(dc: HDC) -> LRESULT {
    let c = *COR_CAMPO.get();
    let priv_ = a().privado && a().busca.is_none();
    let to = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    let r = field_colors(dc, colorref(to(c.r), to(c.g), to(c.b)));
    let fundo = if priv_ { c } else { c };
    unsafe {
        SetTextColor(dc, if luminancia(fundo) < 0.5 { COLORREF(0x00F0F0F0) } else { COLORREF(0x001F1D1D) });
    }
    r
}

pub fn ret_campo() -> RectF {
    *RET_CAMPO.get()
}

pub fn abrir_campo_endereco() {
    let r = *RET_CAMPO.get();
    if r.right <= r.left {
        return;
    }
    let url = if a().cur().inicio || a().vista != Vista::Pagina { String::new() } else { a().cur().url.clone() };
    let campo = rf(r.left + 34.0, r.top + 2.0, r.right - 34.0, r.bottom - 2.0);
    // as sugestões usam o histórico; a página atual vira imagem para ficar por baixo da lista
    a().historico = dados::historico();
    a().sugestoes.clear();
    a().sug_sel = -1;
    *LEN_ANTES.get() = url.chars().count();
    {
        let t = a().cur();
        if let (Some(wv), false) = (t.wv.clone(), t.inicio) {
            crate::web::capturar(t.id, &wv);
        }
    }
    field_open(campo, &url, 13.0, false, |texto, tecla| {
        a().editando = false;
        let escolhida = a().sugestoes.get(a().sug_sel.max(-1) as usize).cloned().filter(|_| a().sug_sel >= 0);
        a().sugestoes.clear();
        a().sug_sel = -1;
        if tecla == 0x0D {
            match escolhida {
                Some(sg) => crate::ir_para(&sg.url),
                None => crate::ir_para(&texto),
            }
        }
        crate::posicionar();
        crate::invalidar();
    });
    // ↑ e ↓ andam pela lista de sugestões (o campo do comum só trata Enter/Esc/Tab)
    unsafe {
        let h = app2d::s().field.h;
        if !h.0.is_null() {
            let velho = SetWindowLongPtrW(h, GWLP_WNDPROC, campo_proc as *const () as isize);
            *PROC_CAMPO.get() = velho;
        }
    }
}

static PROC_CAMPO: Global<isize> = Global::new(0);
static LEN_ANTES: Global<usize> = Global::new(0);
static COMPLETANDO: Global<bool> = Global::new(false);

extern "system" fn campo_proc(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let velho: WNDPROC = std::mem::transmute(*PROC_CAMPO.get());
        // Ctrl+A seleciona tudo (o campo do Windows não faz); os outros atalhos do Safari (Ctrl+T, Ctrl+W...) seguem
        // para a janela, menos os de texto (copiar, colar, desfazer...)
        if m == WM_KEYDOWN && crate::ctrl_pressionado() {
            let vk = w_.0 as u8;
            if vk == b'A' {
                SendMessageW(h, 0x00B1, WPARAM(0), LPARAM(-1)); // EM_SETSEL
                return LRESULT(0);
            }
            if !matches!(vk, b'C' | b'V' | b'X' | b'Z' | b'Y' | 0x25 | 0x27 | 0x08 | 0x2E | 0x24 | 0x23) {
                if let Some(c) = crate::atalho(w_.0 as u16) {
                    if c != cmd::ABRIR_LOCAL {
                        let _ = PostMessageW(a().hwnd, crate::WM_CMD, WPARAM(c as usize), LPARAM(0));
                    }
                    return LRESULT(0);
                }
            }
        }
        if m == WM_KEYDOWN && (w_.0 == 0x26 || w_.0 == 0x28) && !a().sugestoes.is_empty() {
            let n = a().sugestoes.len() as i32;
            let s_ = a().sug_sel;
            a().sug_sel = if w_.0 == 0x28 { (s_ + 1).min(n - 1) } else { (s_ - 1).max(-1) };
            crate::invalidar();
            return LRESULT(0);
        }
        CallWindowProcW(velho, h, m, w_, l)
    }
}

/// uma linha da lista de sugestões: 0 principal resultado, 1 buscar no motor, 2 favorito/histórico
#[derive(Clone, Debug)]
pub struct Sugestao {
    pub tipo: u8,
    pub titulo: String,
    pub url: String,
}

/// EN_CHANGE do campo de endereço: refaz as sugestões e completa o domínio (como o Safari)
pub fn endereco_mudou() {
    if *COMPLETANDO.get() {
        return;
    }
    let h = app2d::s().field.h;
    if h.0.is_null() {
        return;
    }
    let mut b = [0u16; 2048];
    let n = unsafe { GetWindowTextW(h, &mut b) } as usize;
    let texto = String::from_utf16_lossy(&b[..n]);
    let q = texto.trim().to_string();
    let cresceu = texto.chars().count() > *LEN_ANTES.get();
    *LEN_ANTES.get() = texto.chars().count();
    a().sug_sel = -1;
    if q.is_empty() {
        a().sugestoes.clear();
        crate::posicionar();
        crate::invalidar();
        return;
    }
    if !a().ajustes.sugestoes {
        a().sugestoes.clear();
        return;
    }
    let links = dados::sugestoes(&q, &a().favoritos, &a().historico, 7);
    let ql = q.to_lowercase();
    let mut v = Vec::new();
    let topo = links.first().filter(|l| {
        let d = dados::dominio(&l.url).to_lowercase();
        d.trim_start_matches("www.").starts_with(&ql) || d.starts_with(&ql)
    });
    if let Some(l) = topo {
        v.push(Sugestao { tipo: 0, titulo: if l.titulo.is_empty() { dados::dominio(&l.url) } else { l.titulo.clone() }, url: l.url.clone() });
    }
    v.push(Sugestao { tipo: 1, titulo: q.clone(), url: dados::url_de_busca(&q, &a().ajustes.motor) });
    for l in links.iter().skip(if topo.is_some() { 1 } else { 0 }) {
        v.push(Sugestao { tipo: 2, titulo: if l.titulo.is_empty() { dados::dominio(&l.url) } else { l.titulo.clone() }, url: l.url.clone() });
    }
    // completa o domínio do principal resultado enquanto digita (só ao acrescentar letras, nunca ao apagar)
    if cresceu && !q.contains(' ') && !q.contains('/') {
        if let Some(l) = topo {
            let d = dados::dominio(&l.url);
            let d = d.trim_start_matches("www.");
            let dl = d.to_lowercase();
            if dl.starts_with(&ql) && dl.len() > ql.len() {
                let completo = format!("{}{}", texto.trim_start(), &d[ql.len()..]);
                let w_ = wz(&completo);
                *COMPLETANDO.get() = true;
                unsafe {
                    let _ = SetWindowTextW(h, pc(&w_));
                    let ini = texto.trim_start().encode_utf16().count();
                    let fim = completo.encode_utf16().count();
                    SendMessageW(h, 0x00B1, WPARAM(ini), LPARAM(fim as isize)); // EM_SETSEL
                }
                *COMPLETANDO.get() = false;
            }
        }
    }
    if a().sugestoes.is_empty() {
        animar("sug", 170);
    }
    a().sugestoes = v;
    crate::posicionar();
    crate::invalidar();
}

/// a lista de sugestões embaixo do campo (por cima da página, que fica como imagem enquanto se digita)
fn lista_sugestoes() {
    if a().sugestoes.is_empty() || !a().editando {
        return;
    }
    let campo = *RET_CAMPO.get();
    let e = crate::escuro();
    let larg = (campo.right - campo.left).max(420.0);
    let x0 = ((campo.left + campo.right) / 2.0 - larg / 2.0).max(8.0);
    let linha_h = 30.0;
    let cab_h = 24.0;
    // as linhas e os cabeçalhos
    let mut itens: Vec<(Option<String>, Option<usize>)> = Vec::new();
    let mut ultimo = 255u8;
    for (k, sg) in a().sugestoes.iter().enumerate() {
        let tipo = if sg.tipo == 1 { 1 } else { sg.tipo };
        if tipo != ultimo {
            let cab = match tipo {
                0 => t("Top Hit"),
                1 => format!("{} {}", dados::nome_motor(&a().ajustes.motor), t("Search")),
                _ => t("Bookmarks and History"),
            };
            itens.push((Some(cab), None));
            ultimo = tipo;
        }
        itens.push((None, Some(k)));
    }
    let altura: f32 = itens.iter().map(|x| if x.0.is_some() { cab_h } else { linha_h }).sum::<f32>() + 12.0;
    let caixa = rf(x0, campo.bottom + 6.0, x0 + larg, campo.bottom + 6.0 + altura);
    let abre = anim("sug");
    push_clip(rf(caixa.left - 30.0, caixa.top - 10.0, caixa.right + 30.0, caixa.top + (altura + 40.0) * abre));
    let rad = if a().tema == Tema::Sequoia { 10.0 } else { 16.0 };
    sombra(caixa, rad, 2.0);
    fill(caixa, if e { rgb(44, 44, 46, 0.98) } else { rgb(250, 250, 252, 0.98) }, rad);
    stroke_rect(inflate(caixa, -0.5), if e { col(1.0, 1.0, 1.0, 0.12) } else { col(0.0, 0.0, 0.0, 0.1) }, rad - 0.5, 1.0);
    let mut y = caixa.top + 6.0;
    for (cab, k) in itens {
        if let Some(c) = cab {
            text(&c, tf("latB"), rf(caixa.left + 16.0, y, caixa.right - 16.0, y + cab_h), cinza_c());
            y += cab_h;
            continue;
        }
        let k = k.unwrap_or(0);
        let sg = a().sugestoes[k].clone();
        let r = rf(caixa.left + 6.0, y, caixa.right - 6.0, y + linha_h);
        let sel = a().sug_sel == k as i32 || (a().sug_sel < 0 && quente(&r));
        if sel {
            fill(r, azul(), 7.0);
        }
        let tc = if sel { rgb(255, 255, 255, 1.0) } else { texto_c() };
        let t2 = if sel { rgb(255, 255, 255, 0.8) } else { cinza_c() };
        let ic = rf(r.left + 10.0, r.top + 7.0, r.left + 26.0, r.top + 23.0);
        if sg.tipo == 1 {
            icone_lupa(ic, tc);
            text(&sg.titulo, tf("corpo"), rf(ic.right + 10.0, r.top, r.right - 10.0, r.bottom), tc);
        } else {
            if let Some(b) = icone_do_site(&sg.url, None) {
                desenha_bmp(&b, ic, 1.0);
            } else {
                glifo("\u{E774}", "i12", ic, t2);
            }
            let tw = text_w(tf("corpo"), &sg.titulo).min((r.right - r.left) * 0.6);
            text(&sg.titulo, tf("corpo"), rf(ic.right + 10.0, r.top, ic.right + 10.0 + tw, r.bottom), tc);
            let d = dados::dominio(&sg.url);
            text(&format!("— {}", d.trim_start_matches("www.")), tf("corpo"), rf(ic.right + 16.0 + tw, r.top, r.right - 10.0, r.bottom), t2);
        }
        hit(r, Acao::Sugestao(k));
        y += linha_h;
    }
    pop_clip();
}

pub fn editar_busca() {
    let r = *RET_BUSCA.get();
    if r.right <= r.left {
        // a barra ainda não foi desenhada: desenha e abre
        crate::invalidar();
        unsafe {
            let _ = comum::windows::Win32::Graphics::Gdi::UpdateWindow(a().hwnd);
        }
    }
    let r = *RET_BUSCA.get();
    if r.right <= r.left {
        return;
    }
    let texto = a().busca.as_ref().map(|b| b.texto.clone()).unwrap_or_default();
    field_open(rf(r.left + 26.0, r.top + 2.0, r.right - 84.0, r.bottom - 2.0), &texto, 13.0, false, |texto, tecla| {
        if tecla == 0x0D {
            crate::busca_mudou(texto, true);
            // o campo fecha com o Enter; reabre para continuar buscando (Enter = próxima)
            if a().busca.is_some() {
                editar_busca();
            }
        } else if tecla == 0x1B {
            crate::comando(cmd::BUSCAR);
        }
    });
}

// ------------------------------------------------------------------ menus (vidro do WacOS)
fn menu_em(r: RectF, itens: &[Item]) -> i32 {
    let s_ = sc();
    let p = to_screen(a().hwnd, (r.left * s_) as i32, ((r.bottom + 4.0) * s_) as i32);
    let id = mostrar_menu(p, itens);
    crate::invalidar();
    id
}
/// abre um menu de vidro vigiando os cliques na página: a página é uma janela do motor (outro processo) e o laço do
/// menu não via o clique, então o menu não fechava ao clicar nela
pub fn mostrar_menu(p: POINT, itens: &[Item]) -> i32 {
    unsafe {
        comum::windows::Win32::UI::WindowsAndMessaging::SetTimer(a().hwnd, 6, 30, None);
    }
    let id = ctxmenu::show_items(a().hwnd, p, itens);
    unsafe {
        let _ = comum::windows::Win32::UI::WindowsAndMessaging::KillTimer(a().hwnd, 6);
    }
    id
}
/// timer 6: botão apertado em cima da janela do Safari (fora do menu) fecha o menu aberto
pub fn vigiar_menu() {
    use comum::windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    use comum::windows::Win32::UI::WindowsAndMessaging::*;
    if !ctxmenu::is_open() {
        return;
    }
    unsafe {
        let apertado = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|k| (GetAsyncKeyState(k.0 as i32) as u16 & 0x8000) != 0);
        if !apertado {
            return;
        }
        let mut c = POINT::default();
        let _ = GetCursorPos(&mut c);
        let w = WindowFromPoint(c);
        if !w.0.is_null() && GetAncestor(w, GA_ROOT) == a().hwnd {
            ctxmenu::close();
        }
    }
}

pub fn menu_pagina(r: RectF) {
    let leitor = a().cur().leitor;
    let z = (a().cur().zoom * 100.0).round() as i32;
    let titulo = a().cur().titulo.clone();
    let itens = vec![
        Item::new(if titulo.is_empty() { dados::dominio(&a().cur().url) } else { titulo.chars().take(48).collect::<String>() }, 0).disabled(true),
        Item::new(if leitor { t("Hide Reader") } else { t("Show Reader") }, 1).shortcut("Ctrl+Shift+R"),
        Item::new(t("Show Highlights"), 2),
        Item::sep(),
        Item::new(format!("{} ({z}%)", t("Zoom")), 0).disabled(true),
        Item::new(t("Zoom In"), 3).shortcut("Ctrl++"),
        Item::new(t("Zoom Out"), 4).shortcut("Ctrl+-"),
        Item::new(t("Actual Size"), 5).shortcut("Ctrl+0"),
        Item::sep(),
        Item::new(t("Find…"), 6).shortcut("Ctrl+F"),
        Item::new(t("Hide Distracting Items…"), 9),
        Item::new(t("Privacy Report"), 7),
        Item::new(t("Show Page Source"), 8).shortcut("Ctrl+Alt+U"),
    ];
    match menu_em(r, &itens) {
        1 => crate::comando(cmd::LEITOR),
        2 => {
            if let Some(wv) = a().cur().wv.clone() {
                crate::web::destaques(&wv, |s| {
                    *DESTAQUES.get() = s;
                    unsafe {
                        let _ = comum::windows::Win32::UI::WindowsAndMessaging::PostMessageW(a().hwnd, crate::WM_CMD, WPARAM(cmd_destaques() as usize), LPARAM(0));
                    }
                });
            }
        }
        3 => crate::comando(cmd::ZOOM_MAIS),
        4 => crate::comando(cmd::ZOOM_MENOS),
        5 => crate::comando(cmd::ZOOM_REAL),
        6 => crate::comando(cmd::BUSCAR),
        7 => {
            let (total, por, sites) = dados::privacidade();
            let mut s = format!("{} {} {}\n{} {}", t("In the last 30 days, Safari has prevented"), total, t("trackers from profiling you."), sites, t("websites contacted trackers"));
            for (n, c) in por.iter().take(5) {
                s.push_str(&format!("\n• {n} ({c})"));
            }
            message_box(&s, &t("Privacy Report"), MB_OK | MB_ICONINFORMATION);
        }
        8 => crate::comando(cmd::CODIGO),
        9 => {
            // Ocultar Itens que Distraem: clique no que quiser esconder (o próximo clique na página some com o elemento)
            if let Some(wv) = a().cur().wv.clone() {
                crate::web::script(&wv, "(function(){var h=function(e){e.preventDefault();e.stopPropagation();var t=e.target;t.style.transition='opacity .35s,transform .35s';t.style.opacity='0';t.style.transform='scale(.9)';setTimeout(function(){t.style.display='none';},360);document.removeEventListener('click',h,true);document.body.style.cursor='';};document.addEventListener('click',h,true);document.body.style.cursor='crosshair';})()", |_| {});
            }
        }
        _ => {}
    }
}
static DESTAQUES: Global<String> = Global::new(String::new());
pub const fn cmd_destaques() -> u16 {
    720
}
pub fn mostrar_destaques() {
    let s = DESTAQUES.get().clone();
    let r = *RET_CAMPO.get();
    let mut itens = vec![Item::new(t("Highlights"), 0).disabled(true)];
    if s.trim().is_empty() {
        itens.push(Item::new(t("No highlights on this page."), 0).disabled(true));
    }
    for l in s.lines().filter(|l| !l.trim().is_empty()).take(6) {
        let l: String = l.chars().take(70).collect();
        itens.push(Item::new(l, 1));
    }
    if menu_em(r, &itens) == 1 {
        clipboard_set_text(a().hwnd, &s);
    }
}

pub fn menu_compartilhar() {
    let (titulo, url) = (a().cur().titulo.clone(), a().cur().url.clone());
    if url.is_empty() {
        return;
    }
    let l = layout();
    let r = rf(l.w - 130.0, 8.0, l.w - 90.0, 44.0);
    let itens = vec![
        Item::new(if titulo.is_empty() { dados::dominio(&url) } else { titulo.chars().take(44).collect::<String>() }, 0).disabled(true),
        Item::sep(),
        Item::new(t("Email This Page"), 1),
        Item::new(t("Email Link to This Page"), 2),
        Item::new(t("Notes"), 7),
        Item::new(t("Reminders"), 8),
        Item::new(t("Add to Reading List"), 3),
        Item::new(t("Add Bookmark"), 4),
        Item::sep(),
        Item::new(t("Copy"), 5),
        Item::new(t("Print…"), 6),
    ];
    match menu_em(r, &itens) {
        1 | 2 => {
            let corpo = if titulo.is_empty() { url.clone() } else { format!("{titulo}\n{url}") };
            shell_open(&format!("mailto:?subject={}&body={}", dados::codifica(&titulo).replace('+', "%20"), dados::codifica(&corpo).replace('+', "%20")), None);
        }
        3 => crate::comando(cmd::ADD_LEITURA),
        4 => crate::comando(cmd::ADD_FAVORITO),
        5 => {
            clipboard_set_text(a().hwnd, &url);
        }
        6 => crate::comando(cmd::IMPRIMIR),
        7 | 8 => {
            // Notas e Lembretes do WacOS recebem o link pela área de transferência e abrem
            clipboard_set_text(a().hwnd, &format!("{titulo}\n{url}"));
            let exe = exe_dir().join(if menu_compartilhar_alvo_notas() { nomes::EXE_NOTES } else { nomes::EXE_REMINDERS });
            if exe.exists() {
                shell_open(&exe.to_string_lossy(), None);
            }
        }
        _ => {}
    }
}
fn menu_compartilhar_alvo_notas() -> bool {
    true
}

pub fn menu_downloads() {
    let l = layout();
    let r = rf(l.w - 170.0, 8.0, l.w - 130.0, 44.0);
    let mut itens = vec![Item::new(t("Downloads"), 0).disabled(true)];
    let mb = |b: i64| if b >= 1 << 20 { format!("{:.1} MB", b as f64 / 1048576.0) } else { format!("{} KB", (b / 1024).max(1)) };
    for (i, d) in a().downloads.iter().enumerate().rev().take(12) {
        let nome = std::path::Path::new(&d.caminho).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let estado = match d.estado {
            1 => mb(d.total.max(d.recebido)),
            2 => t("Stopped"),
            _ => format!("{} {} {}", mb(d.recebido), t("of"), if d.total > 0 { mb(d.total) } else { "?".into() }),
        };
        itens.push(Item::new(format!("{nome} — {estado}"), 10 + i as i32).disabled(d.estado == 2));
    }
    if a().downloads.is_empty() {
        itens.push(Item::new(t("No Items"), 0).disabled(true));
    }
    itens.push(Item::sep());
    itens.push(Item::new(t("Show in Finder"), 2));
    itens.push(Item::new(t("Clear"), 1));
    match menu_em(r, &itens) {
        1 => a().downloads.retain(|d| d.estado == 0),
        2 => {
            let pasta = a().downloads.last().and_then(|d| std::path::Path::new(&d.caminho).parent().map(|p| p.to_string_lossy().into_owned())).unwrap_or_default();
            let finder = exe_dir().join(nomes::EXE_FINDER);
            if finder.exists() && !pasta.is_empty() {
                shell_open(&finder.to_string_lossy(), Some(&format!("\"{pasta}\"")));
            } else if !pasta.is_empty() {
                shell_open(&pasta, None);
            }
        }
        x if x >= 10 => {
            if let Some(d) = a().downloads.get((x - 10) as usize) {
                if d.estado == 1 {
                    shell_open(&d.caminho.clone(), None);
                }
            }
        }
        _ => {}
    }
    crate::invalidar();
}

pub fn menu_grupos(r: RectF) {
    let n = a().abas.len();
    let mut itens = vec![
        Item::new(if n == 1 { t("1 Tab") } else { format!("{n} {}", t("Tabs")) }, 0).checked(!a().privado),
        Item::new(t("Private"), 1).checked(a().privado),
        Item::sep(),
    ];
    let perfis = dados::perfis();
    for (i, p) in perfis.iter().enumerate() {
        itens.push(Item::new(p.clone(), 10 + i as i32).checked(*p == a().perfil && !a().privado));
    }
    itens.push(Item::sep());
    itens.push(Item::new(t("New Empty Tab Group"), 2));
    itens.push(Item::new(format!("{} ({n})", t("New Tab Group with These Tabs")), 3));
    match menu_em(r, &itens) {
        1 if !a().privado => crate::comando(cmd::JANELA_PRIVADA),
        2 => crate::comando(cmd::NOVA_JANELA),
        3 => {
            let urls: Vec<String> = a().abas.iter().filter(|t| !t.inicio).map(|t| format!("\"{}\"", t.url)).collect();
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            shell_open(&exe, Some(&urls.first().cloned().unwrap_or_default()));
        }
        x if x >= 10 => {
            if let Some(p) = perfis.get((x - 10) as usize) {
                if *p != a().perfil {
                    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    shell_open(&exe, Some(&format!("--perfil \"{p}\"")));
                }
            }
        }
        _ => {}
    }
}

/// cria um perfil (nome dado ou "Profile N") e abre a janela dele; devolve o nome
fn novo_perfil(nome: Option<&str>) -> String {
    let mut v = dados::perfis();
    let base = nome.map(str::to_string).unwrap_or_else(|| t("Profile"));
    let mut nome_ = if nome.is_some() && !v.contains(&base) { base.clone() } else { String::new() };
    let mut k = v.len() + 1;
    while nome_.is_empty() || v.contains(&nome_) {
        nome_ = format!("{base} {k}");
        k += 1;
    }
    v.push(nome_.clone());
    dados::salvar_perfis(&v);
    nome_
}
fn abrir_perfil(p: &str) {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    shell_open(&exe, Some(&format!("--perfil \"{p}\"")));
}

/// Ajustes > Perfis > Importar…: para este perfil ou como um perfil novo do Safari
fn importar_chrome(i: usize, r: RectF) {
    let Some(c) = a().chrome_perfis.get(i).cloned() else { return };
    let itens = [
        Item::new(format!("{} “{}”", t("Import into This Profile"), a().perfil), 1),
        Item::new(format!("{} “{}”", t("Import as a New Profile"), c.nome), 2),
    ];
    let id = menu_em(r, &itens);
    if id <= 0 {
        return;
    }
    let cursor = unsafe { SetCursor(LoadCursorW(None, IDC_WAIT).unwrap_or_default()) };
    if id == 1 {
        let destino = a().perfil.clone();
        let res = crate::chrome::importar(&c, &destino, true, true, true);
        a().favoritos = dados::favoritos();
        a().historico = dados::historico();
        crate::extensoes::instalar_pendentes();
        a().aviso_import = crate::resumo_import(&res);
    } else {
        let destino = novo_perfil(Some(&c.nome));
        let res = crate::chrome::importar(&c, &destino, true, true, true);
        a().aviso_import = format!("{} — {}", crate::resumo_import(&res), destino);
        abrir_perfil(&destino);
    }
    unsafe {
        SetCursor(cursor);
    }
    crate::reconstruir_menu();
}

pub fn menu_extensao(i: usize, r: RectF) {
    let Some(x) = a().extensoes.get(i).cloned() else { return };
    let itens = [
        Item::new(x.nome.clone(), 0).disabled(true),
        Item::sep(),
        Item::new(t("Options…"), 1).disabled(x.opcoes.is_none()),
        Item::new(t("Hide in Toolbar"), 5),
        Item::new(t("Turn Off"), 2),
        Item::new(t("Remove"), 3),
        Item::sep(),
        Item::new(t("Manage Extensions…"), 4),
    ];
    match menu_em(r, &itens) {
        1 => crate::extensoes::abrir_opcoes(i),
        2 => crate::extensoes::ativar(i),
        3 => mudar_ajuste(140 + i as u8, r),
        4 => crate::comando(cmd::EXTENSOES),
        5 => mudar_ajuste(220 + i as u8, r),
        _ => {}
    }
}

pub fn menu_perfis(r: RectF) {
    let perfis = dados::perfis();
    let mut itens: Vec<Item> = perfis.iter().enumerate().map(|(i, p)| Item::new(p.clone(), 10 + i as i32).checked(*p == a().perfil)).collect();
    itens.push(Item::sep());
    itens.push(Item::new(t("New Profile…"), 1));
    match menu_em(r, &itens) {
        1 => {
            // o nome do perfil novo no próprio campo da lateral não cabe: usa "Profile N"
            let mut v = perfis.clone();
            let mut k = v.len() + 1;
            while v.contains(&format!("{} {k}", t("Profile"))) {
                k += 1;
            }
            let nome = format!("{} {k}", t("Profile"));
            v.push(nome.clone());
            dados::salvar_perfis(&v);
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            shell_open(&exe, Some(&format!("--perfil \"{nome}\"")));
        }
        x if x >= 10 => {
            if let Some(p) = perfis.get((x - 10) as usize) {
                if *p != a().perfil {
                    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    shell_open(&exe, Some(&format!("--perfil \"{p}\"")));
                }
            }
        }
        _ => {}
    }
}

pub fn menu_aba(i: usize) {
    let Some(tb) = a().abas.get(i) else { return };
    let url = tb.url.clone();
    let r = a().hits.iter().find(|(_, ac)| *ac == Acao::Aba(i)).map(|x| x.0).unwrap_or(rf(0.0, 0.0, 0.0, 0.0));
    let itens = vec![
        Item::new(t("New Tab"), 1),
        Item::new(t("Duplicate Tab"), 2).disabled(url.is_empty()),
        Item::new(t("Move Tab to New Window"), 3).disabled(url.is_empty()),
        Item::sep(),
        Item::new(t("Copy Link"), 4).disabled(url.is_empty()),
        Item::new(t("Add to Reading List"), 5).disabled(url.is_empty()),
        Item::sep(),
        Item::new(t("Close Tab"), 6),
        Item::new(t("Close Other Tabs"), 7).disabled(a().abas.len() < 2),
    ];
    match menu_em(r, &itens) {
        1 => crate::comando(cmd::NOVA_ABA),
        2 => {
            crate::nova_aba(Some(&url), true);
        }
        3 => {
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            shell_open(&exe, Some(&format!("\"{url}\"")));
            crate::fechar_aba(i);
        }
        4 => {
            clipboard_set_text(a().hwnd, &url);
        }
        5 => {
            let titulo = a().abas[i].titulo.clone();
            if !a().leitura.iter().any(|f| f.url == url) {
                a().leitura.insert(0, dados::Link { titulo, url, quando: dados::agora() });
                dados::salvar_leitura(&a().leitura);
            }
        }
        6 => crate::fechar_aba(i),
        7 => {
            let id = a().abas[i].id;
            while a().abas.len() > 1 {
                let k = if a().abas[0].id == id { 1 } else { 0 };
                crate::fechar_aba(k);
            }
        }
        _ => {}
    }
}

pub fn menu_personalizar(r: RectF) {
    let aj = a().ajustes.clone();
    let itens = vec![
        Item::new(t("Favorites"), 0).checked(true).disabled(true),
        Item::new(t("Frequently Visited"), 1).checked(aj.inicial_frequentes),
        Item::new(t("Privacy Report"), 2).checked(aj.inicial_privacidade),
        Item::new(t("Reading List"), 3).checked(aj.inicial_leitura),
        Item::sep(),
        Item::new(t("Safari Settings…"), 4),
    ];
    match menu_em(rf(r.left - 150.0, r.top - 190.0, r.right, r.top - 190.0), &itens) {
        1 => a().ajustes.inicial_frequentes = !aj.inicial_frequentes,
        2 => a().ajustes.inicial_privacidade = !aj.inicial_privacidade,
        3 => a().ajustes.inicial_leitura = !aj.inicial_leitura,
        4 => crate::comando(cmd::AJUSTES),
        _ => {}
    }
    dados::salvar_ajustes(&a().ajustes);
    crate::invalidar();
}

/// clique num favorito, frequente, item da lista de leitura ou do histórico
pub fn abrir_link(k: u8, i: usize, direito: bool) {
    let lista = match k {
        0 | 4 => a().favoritos.clone(),
        1 => dados::frequentes(&a().historico, 12).into_iter().filter(|l| !a().favoritos.iter().any(|f| dados::dominio(&f.url) == dados::dominio(&l.url))).collect(),
        2 => a().leitura.clone(),
        _ => a().historico.clone(),
    };
    let Some(l) = lista.get(i).cloned() else { return };
    if direito {
        let (x, y) = a().mouse;
        let r = rf(x, y, x, y);
        let mut itens = vec![Item::new(t("Open in New Tab"), 1), Item::new(t("Copy Link"), 2)];
        if k == 0 || k == 2 || k == 4 {
            itens.push(Item::sep());
            itens.push(Item::new(t("Remove"), 3));
        }
        match menu_em(r, &itens) {
            1 => {
                crate::nova_aba(Some(&l.url), false);
            }
            2 => {
                clipboard_set_text(a().hwnd, &l.url);
            }
            3 => {
                if k == 2 {
                    a().leitura.retain(|x| x.url != l.url);
                    dados::salvar_leitura(&a().leitura);
                } else {
                    a().favoritos.retain(|x| x.url != l.url);
                    dados::salvar_favoritos(&a().favoritos);
                    crate::reconstruir_menu();
                }
            }
            _ => {}
        }
        crate::invalidar();
        return;
    }
    if crate::ctrl_pressionado() {
        crate::nova_aba(Some(&l.url), false);
        crate::invalidar();
        return;
    }
    crate::ir_para(&l.url);
}
