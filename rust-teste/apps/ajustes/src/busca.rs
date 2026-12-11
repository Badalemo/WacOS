use std::ops::Range;

use comum::app2d::dw;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::DirectWrite::*;
use comum::{col, pt, rf, w, Cor, RectF};

use crate::modelo::Ctx;

pub fn minusculas(texto: &str) -> String {
    texto.chars().flat_map(char::to_lowercase).collect()
}

pub struct TextoBusca {
    original: String,
    minusculo: String,
}

impl TextoBusca {
    pub fn new(original: String) -> Self {
        let minusculo = minusculas(&original);
        Self {
            original,
            minusculo,
        }
    }

    pub fn marcar(&self, consulta: &str, trecho: bool) -> Option<TextoMarcado> {
        if consulta.is_empty() {
            return None;
        }
        let primeiro = self.minusculo.find(consulta)?;
        // Mapeia os bytes em minúsculas para o texto original. Um caractere pode
        // virar vários em minúsculas, e o DirectWrite usa posições em UTF-16.
        let mut byte = 0;
        let mut limites = Vec::new();
        for (pos, ch) in self.original.char_indices() {
            limites.push((byte, pos));
            byte += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        }
        limites.push((byte, self.original.len()));
        let inicio = if trecho {
            let indice = limites.partition_point(|&(at, _)| at <= primeiro) - 1;
            let pos = limites[indice].1;
            let antes = &self.original[..pos];
            let inicio_palavra = antes.trim_end_matches(|ch: char| !ch.is_whitespace()).len();
            if antes[inicio_palavra..].chars().count() <= 8 {
                inicio_palavra
            } else {
                pos
            }
        } else {
            0
        };
        let prefixo = if inicio > 0 { "…" } else { "" };
        let mut intervalos: Vec<Range<usize>> = Vec::new();
        for (pos, _) in self.minusculo.match_indices(consulta) {
            let de = limites.partition_point(|&(at, _)| at <= pos) - 1;
            let ate = limites.partition_point(|&(at, _)| at < pos + consulta.len());
            let intervalo = limites[de].1..limites[ate].1;
            if let Some(ultimo) = intervalos.last_mut().filter(|r| r.end > intervalo.start) {
                ultimo.end = intervalo.end;
            } else {
                intervalos.push(intervalo);
            }
        }
        let realces = intervalos
            .into_iter()
            .map(|r| {
                let start = prefixo.encode_utf16().count()
                    + self.original[inicio..r.start].encode_utf16().count();
                let len = self.original[r].encode_utf16().count();
                start as u32..(start + len) as u32
            })
            .collect();
        Some(TextoMarcado {
            texto: format!("{prefixo}{}", &self.original[inicio..]),
            realces,
            trecho,
        })
    }
}

pub struct TextoMarcado {
    texto: String,
    realces: Vec<Range<u32>>,
    trecho: bool,
}

pub enum Resultado {
    Titulo(TextoMarcado),
    Trecho(TextoMarcado),
}

fn contraste(accent: Cor) -> Cor {
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * linear(accent.r) + 0.7152 * linear(accent.g) + 0.0722 * linear(accent.b);
    // Ponto em que preto e branco têm o mesmo contraste com o fundo.
    let v = if lum >= 0.179 { 0.0 } else { 1.0 };
    col(v, v, v, 1.0)
}

pub fn desenhar(c: &Ctx, texto: &TextoMarcado, r: RectF, fonte: &IDWriteTextFormat, cor: Cor) {
    unsafe {
        let s = w(&texto.texto);
        let Ok(layout) = dw().CreateTextLayout(&s, fonte, r.right - r.left, r.bottom - r.top)
        else {
            crate::text_raw(c, &texto.texto, r, fonte, cor);
            return;
        };
        if texto.trecho {
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(reticencias) = dw().CreateEllipsisTrimmingSign(fonte) {
                let corte = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                let _ = layout.SetTrimming(&corte, &reticencias);
            }
        }
        let opts = D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
        if let Ok(letras) = c.rt.CreateSolidColorBrush(&contraste(c.accent), None) {
            c.rt.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
            c.br.SetColor(&c.accent);
            for faixa in &texto.realces {
                let faixa = DWRITE_TEXT_RANGE {
                    startPosition: faixa.start,
                    length: faixa.end - faixa.start,
                };
                let mut n = 0;
                let _ = layout.HitTestTextRange(
                    faixa.startPosition,
                    faixa.length,
                    r.left,
                    r.top,
                    None,
                    &mut n,
                );
                let mut areas = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
                if layout
                    .HitTestTextRange(
                        faixa.startPosition,
                        faixa.length,
                        r.left,
                        r.top,
                        Some(&mut areas),
                        &mut n,
                    )
                    .is_ok()
                    && layout.SetDrawingEffect(&letras, faixa).is_ok()
                {
                    for area in areas
                        .iter()
                        .take(n as usize)
                        .filter(|a| !a.isTrimmed.as_bool())
                    {
                        c.rt.FillRectangle(
                            &rf(
                                area.left,
                                area.top,
                                area.left + area.width,
                                area.top + area.height,
                            ),
                            &c.br,
                        );
                    }
                }
            }
            c.rt.PopAxisAlignedClip();
        }
        c.br.SetColor(&cor);
        c.rt.DrawTextLayout(pt(r.left, r.top), &layout, &c.br, opts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marca_todas_as_ocorrencias_em_utf16() {
        let titulo = TextoBusca::new("🔊 Áudio e ÁUDIO".into());
        let marcado = titulo.marcar(&minusculas("áudio"), false).unwrap();
        assert_eq!(marcado.texto, "🔊 Áudio e ÁUDIO");
        assert_eq!(marcado.realces, [3..8, 11..16]);
        assert!(titulo.marcar("vídeo", false).is_none());
        assert!(titulo.marcar("", false).is_none());
    }

    #[test]
    fn trecho_comeca_na_palavra_encontrada() {
        let descricao = TextoBusca::new("Efeito de minimização: Gênio ou Escala".into());
        let marcado = descricao.marcar("gênio", true).unwrap();
        assert_eq!(marcado.texto, "…Gênio ou Escala");
        assert_eq!(marcado.realces, [1..6]);
        let marcado = descricao.marcar("mização", true).unwrap();
        assert_eq!(marcado.texto, "…minimização: Gênio ou Escala");
        assert_eq!(marcado.realces, [5..12]);
    }

    #[test]
    fn preserva_posicoes_quando_minusculas_expandem() {
        let titulo = TextoBusca::new("İ e İ".into());
        let marcado = titulo.marcar("i", false).unwrap();
        assert_eq!(marcado.realces, [0..1, 4..5]);
    }
}
