//! Miniaturas locais. Nenhuma captura de janela ou consulta ao Shell durante o desenho.
use super::*;
use std::time::Instant;

pub struct Reproducao {
    inicio: Instant,
    duracao: f32,
    pub visivel: bool,
}

const ALTURA: f32 = 122.0;

pub fn revelar_efeito(controle: RectF) {
    let falta = controle.bottom + ALTURA + 16.0 - client_dip().1;
    if falta > 0.0 {
        a().scroll_s.snap((rolo_px() + falta).min(max_scroll()));
    }
}

fn numero(chave: &str, padrao: f32) -> f32 {
    SETTINGS
        .get()
        .get(chave)
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(padrao)
}

fn igual(chave: &str, padrao: &str, valor: &str) -> bool {
    SETTINGS.get().get(chave).map_or(padrao, String::as_str) == valor
}

fn permite_animacao() -> bool {
    !igual("reduzir_movimento", "0", "1") && igual("genio", "1", "1")
}

pub fn reproduzir() {
    if navegacao::ativa() && permite_animacao() {
        a().previa = Some(Reproducao {
            inicio: Instant::now(),
            // Duração por sentido em shell/src/genio.rs, ajustada por anim_velocidade.
            duracao: 0.52 * (numero("anim_velocidade", 100.0) / 100.0).clamp(0.5, 2.0),
            visivel: false,
        });
        invalidate();
    }
}

// As duas curvas de shell::anim e shell::genio têm y2 = 1 e derivada de x positiva.
// Newton encontra o parâmetro da curva no instante t.
fn bezier(t: f32, x1: f32, y1: f32, x2: f32) -> f32 {
    if t <= 0.0 || t >= 1.0 {
        return t.clamp(0.0, 1.0);
    }
    let mut u = t;
    for _ in 0..6 {
        let v = 1.0 - u;
        let erro = 3.0 * v * v * u * x1 + 3.0 * v * u * u * x2 + u * u * u - t;
        if erro.abs() < 1e-4 {
            break;
        }
        let dx = 3.0 * v * v * x1 + 6.0 * v * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2);
        u -= erro / dx;
    }
    let v = 1.0 - u;
    3.0 * v * v * u * y1 + 3.0 * v * u * u + u * u * u
}

fn progresso(tempo: f32, escala: bool) -> Option<f32> {
    if tempo >= 2.24 {
        return None;
    }
    // A pausa é só da prévia. Na volta, o Shell inverte o valor já interpolado.
    let volta = tempo > 1.24;
    let t = if volta { tempo - 1.24 } else { tempo.min(1.0) };
    let p = if escala {
        bezier(t, 0.25, 0.1, 0.25)
    } else {
        t
    };
    Some(if volta { 1.0 - p } else { p })
}

fn opacidade(p: f32, escala: bool) -> f32 {
    let inicio = if escala { 0.55 } else { 0.88 };
    1.0 - suave((p - inicio) / (1.0 - inicio))
}

pub fn efeito() -> Row {
    on_click_at(
        custom(ALTURA, |c, r| {
            let permitido = permite_animacao();
            let escala = igual("minimizar_efeito", "genio", "escala");
            let mut p = 0.0;
            if let Some(anim) = a().previa.as_mut() {
                if permitido && r.bottom > a().m.tool_h && r.top < client_dip().1 {
                    if let Some(valor) =
                        progresso(anim.inicio.elapsed().as_secs_f32() / anim.duracao, escala)
                    {
                        p = valor;
                        anim.visivel = true;
                    }
                }
            }
            let meio = (r.left + r.right) * 0.5;
            let cy = (r.top + r.bottom) * 0.5;
            let largura = 178.0_f32.min((meio - r.left - 16.0).max(90.0));
            let x = meio - 10.0;
            cena(c, rf(x - largura, cy - 51.0, x, cy + 51.0), p, escala);
            let destino = if igual("dock_minimizar_no_icone", "0", "1") {
                tr_pick("No ícone do app", "Into app icon")
            } else {
                tr_pick("No Dock", "Into Dock")
            };
            let direita = meio + 12.0;
            text_raw(
                c,
                &destino,
                rf(direita, cy - 28.0, r.right - 6.0, cy - 5.0),
                &c.bold,
                c.text,
            );
            if permitido {
                let label = tr_pick("Reproduzir", "Replay");
                let w = text_width_literal(&label, &c.body) + 32.0;
                button_face(c, rf(direita, cy + 3.0, direita + w, cy + 27.0), &label);
            } else {
                let msg = tr_pick("Animações desativadas", "Motion disabled");
                text_raw(
                    c,
                    &msg,
                    rf(direita, cy, r.right - 8.0, cy + 32.0),
                    &c.note,
                    c.text2,
                );
            }
        }),
        |_, _| reproduzir(),
    )
}

fn suave(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn misturar(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// Coordenadas locais: u cruza a janela, v avança em direção ao Dock.
// O mesmo funil de genio::strip_at, orientado para a borda selecionada.
fn projetar(j: RectF, alvo: RectF, p: f32, escala: bool, u: f32, v: f32) -> Ponto {
    let y0 = misturar(j.top, j.bottom, v);
    if p == 0.0 {
        return pt(misturar(j.left, j.right, u), y0);
    }
    let y1 = misturar(alvo.top, alvo.bottom, v);
    if escala {
        let fator = ((alvo.right - alvo.left) / (j.right - j.left))
            .min((alvo.bottom - alvo.top) / (j.bottom - j.top));
        let x = misturar(j.left, j.right, u);
        let cx = (alvo.left + alvo.right) * 0.5;
        let cy = (alvo.top + alvo.bottom) * 0.5;
        return pt(
            misturar(x, cx + (u - 0.5) * (j.right - j.left) * fator, p),
            misturar(y0, cy + (v - 0.5) * (j.bottom - j.top) * fator, p),
        );
    }
    // Duas fases de genio::strip_at: a base desce primeiro e o topo espera o funil.
    let inicio = misturar(0.34, 0.06, v);
    let fim = misturar(1.0, 0.80, v);
    let t = (p - inicio) / (fim - inicio);
    let y = misturar(y0, y1, bezier(t, 0.32, 0.0, 0.22));
    let curva = |u: f32| 0.5 - 0.5 * (std::f32::consts::PI * u).cos();
    let altura = (alvo.top - j.top).max(40.0);
    let pos = ((y - j.top) / altura).clamp(0.0, 1.0);
    let k = curva((p / 0.42).clamp(0.0, 1.0)) * curva(pos.powf(1.22));
    pt(
        misturar(
            misturar(j.left, j.right, u),
            misturar(alvo.left, alvo.right, u),
            k,
        ),
        y,
    )
}

unsafe fn janela(c: &Ctx, j: RectF, alvo: RectF, p: f32, escala: bool, borda: &str) {
    let local = |r: RectF| match borda {
        "esquerda" => rf(r.top, -r.right, r.bottom, -r.left),
        "direita" => rf(r.top, r.left, r.bottom, r.right),
        _ => r,
    };
    let mapear = |u: f32, v: f32| {
        let q = projetar(local(j), local(alvo), p, escala, u, v);
        match borda {
            "esquerda" => pt(-q.y, q.x),
            "direita" => pt(q.y, q.x),
            _ => q,
        }
    };
    let alpha = opacidade(p, escala);
    if alpha < 0.01 {
        return;
    }
    let forma = |x: f32, y: f32, w: f32, h: f32, raio: f32, mut cor: Cor| {
        cor.a *= alpha;
        let r = local(rf(
            misturar(j.left, j.right, x),
            misturar(j.top, j.bottom, y),
            misturar(j.left, j.right, x + w),
            misturar(j.top, j.bottom, y + h),
        ));
        let base = local(j);
        let u0 = (r.left - base.left) / (base.right - base.left);
        let u1 = (r.right - base.left) / (base.right - base.left);
        let v0 = (r.top - base.top) / (base.bottom - base.top);
        let v1 = (r.bottom - base.top) / (base.bottom - base.top);
        let a = mapear(u0, v0);
        let b = mapear(u1, v1);
        if escala || p == 0.0 || (v1 - v0) < 0.09 {
            let rect = rf(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y));
            fill_rr(c, rect, raio * (1.0 - p), cor);
            return;
        }
        let Ok(path) = d2d().CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = path.Open() else { return };
        sink.BeginFigure(a, D2D1_FIGURE_BEGIN_FILLED);
        let n = ((v1 - v0) * 22.0).ceil() as usize;
        for i in 1..=n {
            sink.AddLine(mapear(u0, misturar(v0, v1, i as f32 / n as f32)));
        }
        for i in (0..=n).rev() {
            sink.AddLine(mapear(u1, misturar(v0, v1, i as f32 / n as f32)));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            c.br.SetColor(&cor);
            c.rt.FillGeometry(&path, &c.br, None);
        }
    };
    let papel = if c.dark {
        rgb(49, 52, 64, 1.0)
    } else {
        rgb(251, 252, 255, 1.0)
    };
    forma(0.0, 0.0, 1.0, 1.0, 4.0, papel);
    forma(
        0.035,
        0.18,
        0.24,
        0.76,
        2.0,
        Cor {
            a: 0.16,
            ..c.accent
        },
    );
    forma(0.05, 0.26, 0.21, 0.105, 1.2, c.accent);
    for (i, cor) in [
        rgb(255, 99, 89, 1.0),
        rgb(255, 189, 52, 1.0),
        rgb(45, 202, 80, 1.0),
    ]
    .into_iter()
    .enumerate()
    {
        forma(0.047 + 0.053 * i as f32, 0.065, 0.032, 0.055, 1.7, cor);
    }
    for i in 0..3 {
        let y = 0.23 + i as f32 * 0.23;
        forma(0.34, y, 0.59, 0.145, 2.0, Cor { a: 0.075, ..c.text });
        forma(
            0.38,
            y + 0.055,
            0.21 + (i % 2) as f32 * 0.12,
            0.035,
            1.0,
            Cor { a: 0.34, ..c.text },
        );
        forma(
            0.805,
            y + 0.033,
            0.09,
            0.08,
            2.4,
            if i == 1 { c.text3 } else { c.accent },
        );
    }
}

unsafe fn fundo(c: &Ctx, tela: RectF) {
    let azul = if c.dark {
        rgb(39, 54, 107, 1.0)
    } else {
        rgb(120, 179, 252, 1.0)
    };
    let violeta = if c.dark {
        rgb(110, 71, 141, 1.0)
    } else {
        rgb(193, 162, 241, 1.0)
    };
    if let Some(grad) = gradient(
        c,
        &[
            (0.0, azul),
            (0.56, Cor { a: 1.0, ..c.accent }),
            (1.0, violeta),
        ],
        pt(tela.left, tela.top),
        pt(tela.right, tela.bottom),
    ) {
        c.rt.FillRoundedRectangle(&rr(tela, 9.0, 9.0), &grad);
    } else {
        fill_rr(c, tela, 9.0, azul);
    }
    stroke_rr(c, tela, 9.0, c.line, 0.8);
}

pub fn dock(c: &Ctx, area: RectF) {
    let x = (area.left + area.right) * 0.5;
    let y = (area.top + area.bottom) * 0.5;
    cena(c, rf(x - 114.0, y - 64.0, x + 114.0, y + 64.0), 0.0, false);
}

fn cena(c: &Ctx, tela: RectF, p: f32, escala: bool) {
    let x = (tela.left + tela.right) * 0.5;
    let y = (tela.top + tela.bottom) * 0.5;
    let lado = if igual("dock_posicao", "baixo", "direita") {
        "direita"
    } else if igual("dock_posicao", "baixo", "esquerda") {
        "esquerda"
    } else {
        "baixo"
    };
    let vertical = lado != "baixo";
    let tamanho = numero("tamanho", 48.0).clamp(16.0, 128.0);
    let base = 5.0 + tamanho * 0.0625;
    let zoom = if igual("ampliacao", "0", "1") {
        base.max(5.0 + numero("ampliacao_tamanho", 128.0).clamp(16.0, 256.0) * 0.0625)
    } else {
        base
    };
    let espaco = 2.0 + numero("dock_espaco", 0.0).clamp(0.0, 32.0) * 0.18;
    let margem = 3.0 + numero("dock_margem", 5.0).clamp(0.0, 40.0) * 0.21;
    let limite = if vertical {
        tela.bottom - tela.top
    } else {
        tela.right - tela.left
    };
    let escala_icones = ((limite - 16.0) / (base * 6.0 + zoom + 6.0 * espaco)).min(1.0);
    let (base, zoom, espaco) = (
        base * escala_icones,
        zoom * escala_icones,
        espaco * escala_icones,
    );
    let meio = 3.0 * (base + espaco) + zoom * 0.5;
    let bloco = |a: f32, b: f32, fora: f32, dentro: f32| match lado {
        "esquerda" => rf(
            tela.left + margem + fora,
            y + a,
            tela.left + margem + dentro,
            y + b,
        ),
        "direita" => rf(
            tela.right - margem - dentro,
            y + a,
            tela.right - margem - fora,
            y + b,
        ),
        _ => rf(
            x + a,
            tela.bottom - margem - dentro,
            x + b,
            tela.bottom - margem - fora,
        ),
    };
    let painel = bloco(-meio - 3.0, meio + 3.0, 0.0, base + 8.0);
    let tahoe = igual("liquid_glass", "0", "1");
    let raio = (base + 8.0)
        * 0.005
        * numero("dock_raio", if tahoe { 61.0 } else { 43.0 }).clamp(0.0, 100.0);
    let opacidade =
        numero("dock_opacidade", if tahoe { 39.0 } else { 45.0 }).clamp(0.0, 100.0) / 100.0;
    let cor = match SETTINGS.get().get("dock_cor").map(String::as_str) {
        Some("destaque") => c.accent,
        Some("clara") => rgb(255, 255, 255, 1.0),
        Some("escura") => rgb(18, 19, 26, 1.0),
        _ if c.dark => rgb(21, 24, 38, 1.0),
        _ => rgb(255, 255, 255, 1.0),
    };
    let cores = [
        rgb(37, 149, 251, 1.0),
        rgb(51, 198, 112, 1.0),
        rgb(252, 164, 37, 1.0),
        rgb(248, 249, 255, 1.0),
        rgb(235, 71, 116, 1.0),
        rgb(144, 87, 240, 1.0),
        rgb(57, 191, 208, 1.0),
    ];
    let indicadores = igual("indicadores", "1", "1");
    let traco = igual("dock_indicador", "ponto", "traco");
    let grande = igual("dock_indicador_tamanho", "normal", "grande");
    let destino = if igual("dock_minimizar_no_icone", "0", "1") {
        3
    } else {
        6
    };
    let mut inicio = -meio;
    let mut alvo = painel;
    unsafe {
        fundo(c, tela);
        fill_rr(
            c,
            painel,
            raio,
            Cor {
                a: opacidade,
                ..cor
            },
        );
        stroke_rr(c, painel, raio, rgb(255, 255, 255, 0.42), 0.7);
        for (i, cor) in cores.into_iter().enumerate() {
            let d = if i == 3 { zoom } else { base };
            let icone = bloco(inicio, inicio + d, 4.5, 4.5 + d);
            if i == destino {
                alvo = icone;
            }
            if i == 6 && igual("dock_separador", "1", "1") {
                fill_rr(
                    c,
                    bloco(
                        inicio - espaco / 2.0 - 0.3,
                        inicio - espaco / 2.0 + 0.3,
                        2.0,
                        base + 6.0,
                    ),
                    0.3,
                    c.text2,
                );
            }
            fill_rr(c, icone, d * 0.245, cor);
            stroke_rr(c, icone, d * 0.245, rgb(255, 255, 255, 0.42), 0.55);
            let centro = inicio + d / 2.0;
            if i == 3 {
                fill_ellipse(
                    c,
                    pt(
                        (icone.left + icone.right) * 0.5,
                        (icone.top + icone.bottom) * 0.5,
                    ),
                    d * 0.27,
                    c.accent,
                );
            }
            if indicadores && matches!(i, 0 | 2 | 3) {
                let r = if grande { 1.1 } else { 0.72 };
                let w = if traco { d * 0.28 } else { r };
                fill_rr(
                    c,
                    bloco(centro - w, centro + w, 2.1 - r, 2.1 + r),
                    r,
                    c.text,
                );
            }
            inicio += d + espaco;
        }
        let altura = tela.bottom - tela.top;
        let largura = tela.right - tela.left;
        let centro_x = x + match lado {
            "esquerda" => 13.0,
            "direita" => -13.0,
            _ => 0.0,
        };
        let folga = numero("dock_folga", 0.0).clamp(0.0, 24.0) * 0.25;
        let baixo = if vertical {
            tela.bottom - 15.0
        } else {
            painel.top - 6.0 - folga - (zoom - base).max(0.0)
        };
        let j = rf(
            centro_x - largura * 0.27,
            tela.top + altura * 0.112,
            centro_x + largura * 0.27,
            baixo,
        );
        janela(c, j, alvo, p, escala, lado);
    }
}

pub fn mesa(c: &Ctx, area: RectF) {
    let x = (area.left + area.right) * 0.5;
    let y = (area.top + area.bottom) * 0.5;
    let largura = (area.right - area.left - 12.0).min(340.0);
    let tela = rf(x - largura / 2.0, y - 56.0, x + largura / 2.0, y + 56.0);
    unsafe {
        fundo(c, tela);
    }
    if igual("mesa_icones", "1", "0") {
        return;
    }
    let d = 14.0 + numero("mesa_icone_tamanho", 64.0).clamp(16.0, 128.0) * 0.34;
    let passo = (d + 36.0 + numero("mesa_espaco", 0.0).clamp(-20.0, 80.0) * 0.37)
        .min((largura - 76.0) * 0.5);
    let escala = numero("mesa_texto", 12.0).clamp(10.0, 16.0) / 12.0;
    let pilhas = igual("mesa_pilhas", "0", "1");
    let escuro = !c.dark && igual("mesa_nome_escuro", "1", "1");
    let nomes = [
        tr_pick("Fotos", "Photos"),
        tr_pick("Notas", "Notes"),
        tr_pick("Projetos", "Projects"),
    ];
    for (i, nome) in nomes.iter().enumerate() {
        let cx = x + (i as f32 - 1.0) * passo;
        let cy = y - 9.0;
        let r = rf(cx - d * 0.5, cy - d * 0.36, cx + d * 0.5, cy + d * 0.36);
        unsafe {
            if pilhas {
                for j in [2.0, 1.0] {
                    fill_rr(
                        c,
                        rf(
                            r.left + j * 2.0,
                            r.top - j * 3.0,
                            r.right + j * 2.0,
                            r.bottom - j * 3.0,
                        ),
                        d * 0.08,
                        rgb(199, 220, 255, 0.84),
                    );
                }
            }
            if i == 2 {
                fill_rr(
                    c,
                    rf(r.left, r.top - d * 0.09, cx, r.top + d * 0.15),
                    d * 0.07,
                    rgb(87, 173, 247, 1.0),
                );
                fill_rr(c, r, d * 0.08, rgb(103, 201, 255, 1.0));
            } else {
                fill_rr(c, r, d * 0.08, rgb(255, 255, 255, 1.0));
                if i == 0 {
                    fill_rr(c, inflate(r, -d * 0.06), d * 0.05, rgb(74, 165, 224, 1.0));
                    fill_ellipse(
                        c,
                        pt(cx + d * 0.18, cy - d * 0.08),
                        d * 0.125,
                        rgb(255, 216, 100, 1.0),
                    );
                } else {
                    fill_rr(
                        c,
                        rf(r.left, r.top, r.right, r.top + d * 0.17),
                        d * 0.045,
                        rgb(255, 199, 58, 1.0),
                    );
                    for k in 0..3 {
                        let linha = cy + d * (k as f32 * 0.12 - 0.05);
                        fill_rr(
                            c,
                            rf(r.left + 0.1 * d, linha, r.right - 0.1 * d, linha + 1.0),
                            0.4,
                            rgb(189, 193, 198, 1.0),
                        );
                    }
                }
            }
            let top = r.bottom + 4.0;
            let mut old = mat::ident();
            c.rt.GetTransform(&mut old);
            c.rt.SetTransform(&mat::mul(&mat::scale(escala, escala, cx, top + 9.0), &old));
            let label = rf(
                cx - 0.5 * passo / escala,
                top,
                cx + 0.5 * passo / escala,
                top + 18.0,
            );
            let cor = if escuro {
                rgb(12, 22, 48, 1.0)
            } else {
                rgb(255, 255, 255, 1.0)
            };
            text_raw(c, nome, label, &c.center, cor);
            c.rt.SetTransform(&old);
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn uma_reproducao_volta_ao_inicio_e_para() {
        for escala in [false, true] {
            assert_eq!(progresso(0.0, escala), Some(0.0));
            assert_eq!(progresso(1.1, escala), Some(1.0));
            assert_eq!(progresso(2.24, escala), None);
        }
        assert_eq!(progresso(0.25, false), Some(0.25));
        assert!((progresso(1.49, false).unwrap() - 0.75).abs() < 0.001);
        assert!((progresso(0.5, true).unwrap() - 0.8024).abs() < 0.001);
        assert!((progresso(1.74, true).unwrap() - 0.1976).abs() < 0.001);
    }

    #[test]
    fn genio_segue_as_duas_fases_e_desaparece_no_final() {
        let j = rf(0.0, 0.0, 100.0, 60.0);
        let alvo = rf(80.0, 80.0, 90.0, 90.0);
        let borda = |p, v| projetar(j, alvo, p, false, 0.0, v);
        assert_eq!(borda(0.06, 1.0).y, 60.0);
        assert_eq!(borda(0.34, 0.0).y, 0.0);
        assert!(borda(0.34, 1.0).y > 60.0);
        assert_eq!(borda(0.80, 1.0).y, 90.0);
        assert!(borda(0.80, 0.0).y < 80.0);
        assert_eq!(opacidade(0.88, false), 1.0);
        assert!((opacidade(0.94, false) - 0.5).abs() < 0.001);
        assert_eq!(opacidade(1.0, false), 0.0);
        assert_eq!(opacidade(0.55, true), 1.0);
        assert_eq!(opacidade(1.0, true), 0.0);
    }

    #[test]
    fn escala_preserva_proporcao_e_genio_afunila() {
        let j = rf(0.0, 0.0, 100.0, 60.0);
        let alvo = rf(80.0, 80.0, 90.0, 90.0);
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let a = projetar(j, alvo, t, true, 0.0, 0.0);
            let b = projetar(j, alvo, t, true, 1.0, 1.0);
            assert!(((b.x - a.x) / (b.y - a.y) - 100.0 / 60.0).abs() < 0.001);
        }
        let largura =
            |v| projetar(j, alvo, 0.5, false, 1.0, v).x - projetar(j, alvo, 0.5, false, 0.0, v).x;
        assert!(largura(0.0) > largura(1.0));
        assert_eq!(projetar(j, alvo, 1.0, false, 1.0, 1.0).y, 90.0);
    }
}
