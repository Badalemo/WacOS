// backdrop_rg.rs, rg::gpu: o vidro real desenhado por um shader do Direct3D 11 (vidro_gpu=1, Ajustes > Transparência
// e Efeitos > "Vidro pela GPU (DirectX)"). Incluído dentro do módulo rg: usa a mesma textura da tela montada (rg.tex)
// e o mesmo dispositivo da captura, e entrega o resultado como um bitmap do D2D para o draw_piece desenhar no lugar da
// cadeia de efeitos (recorte -> desfoque -> saturação -> deslocamento x3 -> matriz de cor x3).
//
// Por que um shader: a cadeia do D2D usa mapas de deslocamento e de brilho calculados na CPU para cada tamanho de
// peça (num painel crescendo, um mapa a cada 32 px, esticado) e copia o fundo três vezes para a aberração cromática.
// Aqui tudo sai por pixel, da forma exata da peça:
//   1. reduz o recorte atrás da peça (1x, 1/2 ou 1/4, conforme o desfoque) com média de caixa;
//   2. gaussiano separável (horizontal + vertical) com pares de amostras lineares, no sigma pedido;
//   3. passada final: distância até a borda (retângulo arredondado), perfil de lente convexa (lei de Snell, n = 1,5,
//      o mesmo do snell_at), uma lupa leve no miolo, dispersão (vermelho/verde/azul dobram diferente numa amostra
//      cada), vibrância (saturação 1,8) e o brilho especular: o fio na beirada, a luz de cima, o reflexo interno
//      embaixo e um Fresnel na faixa da borda.
// Se qualquer coisa falhar (d3dcompiler ausente, shader recusado, textura, dispositivo perdido), `desenhar` devolve
// false, anota no shell.log uma vez e o draw_piece segue pela cadeia do D2D, como sem o ajuste.
pub(super) mod gpu {
    use super::*;
    use comum::windows::Win32::Graphics::Direct3D::*;
    use comum::windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    /// o shader falhou nesta sessão do Shell: fica a cadeia do D2D (a mensagem sai uma vez só)
    static FALHOU: AtomicBool = AtomicBool::new(false);
    /// medidas para o log de 10 s do vidro real: peças desenhadas e o tempo de CPU somado (µs)
    pub(super) static N: AtomicI32 = AtomicI32::new(0);
    pub(super) static US: AtomicU64 = AtomicU64::new(0);
    /// a peça é a lente de um ícone de vidro (Dock, Transparente/Tingido): o material do Dock um tom acima,
    /// como o corpo dos ícones do Clear do macOS 26
    pub(super) static ICONE: AtomicBool = AtomicBool::new(false);
    /// quanto da tinta da peça fica por cima do vidro pela GPU no claro (diag_vidro_claro, 6º número, troca na hora)
    pub fn tinta_claro() -> f32 {
        let d: Vec<f32> = crate::shell::setting("diag_vidro_claro", "").split(',').filter_map(|v| v.trim().parse().ok()).collect();
        if d.len() == 6 {
            d[5].clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    const HLSL: &str = r#"
Texture2D T0 : register(t0);
SamplerState S0 : register(s0);
cbuffer C : register(b0) { float4 a; float4 b; float4 c; float4 d; float4 e; float4 f; float4 g; float4 h; };
struct V { float4 pos : SV_Position; };
V vs(uint id : SV_VertexID) {
    V o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
// a = (x0, y0, ds, 0) do recorte na tela; b.xy = 1 / tamanho da tela
float4 ps_down(V i) : SV_Target {
    float2 s = a.xy + i.pos.xy * a.z;
    float3 r;
    if (a.z > 3.0) {
        r = T0.SampleLevel(S0, (s + float2(-1, -1)) * b.xy, 0).rgb + T0.SampleLevel(S0, (s + float2(1, -1)) * b.xy, 0).rgb
          + T0.SampleLevel(S0, (s + float2(-1, 1)) * b.xy, 0).rgb + T0.SampleLevel(S0, (s + float2(1, 1)) * b.xy, 0).rgb;
        r *= 0.25;
    } else {
        r = T0.SampleLevel(S0, s * b.xy, 0).rgb;
    }
    return float4(r, 1);
}
// a = (dir.x, dir.y, sigma, pares); b = (1/largura, 1/altura, largura válida, altura válida) da textura de entrada
float3 amostra(float2 q) { return T0.SampleLevel(S0, clamp(q, 0.5, b.zw - 0.5) * b.xy, 0).rgb; }
float4 ps_blur(V i) : SV_Target {
    float2 p = i.pos.xy;
    float sg = max(a.z, 0.01);
    int n = (int)a.w;
    float3 acc = amostra(p);
    float ws = 1;
    [loop] for (int k = 1; k <= n; k += 2) {
        float w1 = exp(-(k * k) / (2 * sg * sg));
        float w2 = exp(-((k + 1) * (k + 1)) / (2 * sg * sg));
        float w = w1 + w2;
        float o = (k * w1 + (k + 1) * w2) / w;
        acc += w * (amostra(p + a.xy * o) + amostra(p - a.xy * o));
        ws += 2 * w;
    }
    return float4(acc / ws, 1);
}
// o perfil da borda: squircle convexo h(t) = (1 - (1 - t)^4)^(1/4), t = 0 na beirada e 1 no fim da faixa
float inclinacao(float t) {
    float x = max(t, 1e-4);
    float u = 1 - x;
    float u3 = u * u * u;
    return u3 / pow(max(1 - u3 * u, 1e-6), 0.75) * 2.5;
}
float snell(float t) {
    float th = atan(inclinacao(t));
    float tr = asin(sin(th) / 1.5);
    return tan(th - tr);
}
float3 fundo(float2 q) { return T0.SampleLevel(S0, clamp(q / c.z, 0.5, d.zw - 0.5) * d.xy, 0).rgb; }
// a = (w, h, raio, faixa da lente); b = (desvio máx, máx do snell, dispersão, saturação)
// c = (deslocamento do recorte x, y, ds, lupa); d = (1/larg, 1/alt, larg válida, alt válida) do fundo desfocado
// e = (px, ganho do brilho, clarear, faixa do brilho); f = (luz x, luz y, teto da lupa, mistura da curva)
// g = (luma mínima, luma máxima da curva, 0, 0): a receita dockLight/dockDark do macOS 26 (CoreMaterial)
// h = (estilo lente líquida, x da célula, linha escura da borda, y da célula): a célula é o canto da peça no alvo (0, 0
//     fora da folha de lentes dos ícones); vidro_lente=1, o material
//     do rust-glass (MasterKPG, MIT/Apache): arco-íris contínuo, borda com a cor do corpo e o fio com a cor do conteúdo
float3 vibra(float3 c, float s) { float l = dot(c, float3(0.299, 0.587, 0.114)); return max(lerp(l.xxx, c, s), 0); }
float4 ps_vidro(V i) : SV_Target {
    float2 p = i.pos.xy - h.yw;
    float2 hs = a.xy * 0.5;
    float r = min(a.z, min(hs.x, hs.y));
    float2 cp = p - hs;
    float2 q = abs(cp) - (hs - r);
    float sd;
    float2 n;
    if (q.x > 0 && q.y > 0) {
        float l = length(q);
        sd = l - r;
        n = q / max(l, 1e-4);
    } else if (q.x > q.y) {
        sd = q.x - r;
        n = float2(1, 0);
    } else {
        sd = q.y - r;
        n = float2(0, 1);
    }
    // g.z = 1: a forma do ícone do macOS (superelipse |x|^n + |y|^n = 1, n = g.w), no lugar do retângulo arredondado:
    // a lente do ícone com o canto comum ficava como um segundo contorno por dentro do ícone
    if (g.z > 0.5) {
        float2 u = max(abs(cp) / hs, 1e-4);
        float s = pow(pow(u.x, g.w) + pow(u.y, g.w), 1.0 / g.w);
        float2 gr = pow(u, g.w - 1) / pow(max(s, 1e-4), g.w - 1) / hs;
        float gl = max(length(gr), 1e-6);
        sd = (s - 1) / gl;
        n = gr / gl;
    }
    n *= float2(cp.x < 0 ? -1 : 1, cp.y < 0 ? -1 : 1);
    float cov = saturate(0.5 - sd);
    float dd = max(-sd, 0);
    float t = saturate(dd / max(a.w, 1e-3));
    float2 D = -n * (b.x * snell(t) / b.y);
    D += clamp(-cp * c.w, -f.z, f.z);
    float2 base = p + c.xy;
    float3 col = float3(fundo(base + D * (1 + b.z)).r, fundo(base + D).g, fundo(base + D * (1 - b.z)).b);
    float2 Lh = normalize(f.xy);
    float anh = dot(n, Lh);
    float perto = max(anh, 0), longe = max(-anh, 0);
    float meio = max(min(hs.x, hs.y), 1);
    if (h.x > 0.5) {
        // rust-glass: a luz atravessa a lente em 8 comprimentos de onda (o vermelho dobra mais que o azul), sem os
        // três degraus de cor da amostra única por canal; no lado de saída da luz a dispersão inverte
        float par = lerp(1.0, -0.55, smoothstep(0.0, 0.5, longe));
        float3 soma = 0, pesos = 0;
        [unroll] for (int k = 0; k < 8; k++) {
            float tt = (k + 0.5) / 8.0;
            float3 wk = max(1 - abs(tt.xxx - float3(0, 0.5, 1)) * 1.9, 0);
            float hue = 1 - 2 * tt;
            soma += fundo(base + D * (1 + b.z * par * hue)) * wk;
            pesos += wk;
        }
        col = soma / pesos;
        // a luz das redondezas escorre para a beirada (light_spill)
        // (desligado, 19/12: o vidro do WacOS fica sem a luz embaixo; era o light_spill)
    }
    // cor do material do Dock (dockLight: saturação 1,8, +0,08, curva de luma 0,30..0,77 a 50 %): o vidro nunca fica
    // preto nem estourado, como no Mac
    float3 w709 = float3(0.2126, 0.7152, 0.0722);
    float lum = dot(col, w709);
    col = saturate(lerp(lum.xxx, col, b.w) + e.z);
    float l2 = max(dot(col, w709), 1e-3);
    col = saturate(col + (lerp(g.x, g.y, l2) - l2) * f.w); // soma (não multiplica): o preto também sobe
    // fio de luz da Apple: 1 px, a luz principal no alto à esquerda e a de preenchimento embaixo à direita; nos lados
    // retos quase some. Um brilho bem curto (3 px) logo para dentro, sem a faixa leitosa
    float px = e.x;
    float2 L = normalize(f.xy);
    float an = dot(n, L);
    // o fio igual em volta toda (19/12: "remover essa luz embaixo de tudo"); antes a luz de preenchimento acendia o
    // lado de baixo (0,10 + 0,90 perto² + 0,50 longe²)
    float luz = 0.55 + 0.0 * an;
    float fio = exp(-dd / (0.5 * px));
    if (h.x > 0.5) {
        // perto da luz uma sombra leve, do outro lado a luz que a lente concentrou (inner_shadow / inner_glow)
        float corpo = max(min(meio * 0.95, 34 * e.x), 1);
        float ee = 1 - smoothstep(0, corpo, dd);
        col *= 1 - 0.05 * ee * ee * perto;
        // (sem a luz que a lente concentrava do outro lado: era a borda de baixo acesa)
        // a linha escura logo dentro do contorno leva a cor do corpo inteiro (é onde os raios mais viram)
        float lin = exp(-pow(max(dd - 0.18 * e.x, 0) / max(0.40 * e.x, 0.7), 2));
        if (lin > 0.01 && h.z > 0) {
            float3 cc = vibra(fundo(lerp(base - n * meio, base - cp, 0.8)), 10.0);
            col = lerp(col, cc * 0.5, h.z * lin * (1 - 0.92 * smoothstep(0.1, 0.8, longe)));
        }
    }
    float dentro = dd < e.w ? (1 - dd / e.w) : 0;
    float al = saturate((0.85 * fio + 0.12 * dentro * dentro) * luz * e.y);
    float3 fio_cor = h.x > 0.5 ? lerp(float3(1, 1, 1), min(vibra(col, 1.4) * 1.5 + 0.15, 1), 0.25) : float3(1, 1, 1);
    col = lerp(col, fio_cor, al);
    return float4(col * cov, cov);
}
"#;

    struct Alvo {
        tex: ID3D11Texture2D,
        rtv: ID3D11RenderTargetView,
        srv: ID3D11ShaderResourceView,
        w: u32,
        h: u32,
        bmp: Option<ID2D1Bitmap1>,
        /// o bitmap da mesma textura no dc de outra janela (lentes_na_ui): o dc e o bitmap
        bmp_ui: Option<(ID2D1DeviceContext, ID2D1Bitmap1)>,
    }
    #[derive(Default)]
    struct Gpu {
        vs: Option<ID3D11VertexShader>,
        down: Option<ID3D11PixelShader>,
        blur: Option<ID3D11PixelShader>,
        vidro: Option<ID3D11PixelShader>,
        samp: Option<ID3D11SamplerState>,
        cb: Option<ID3D11Buffer>,
        /// a textura da tela (rg.tex) e a vista dela; refeita quando o rg recria a textura
        tela: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
        /// 0 e 1: o fundo reduzido e desfocado (vai e volta); 2: a peça pronta (com o bitmap do D2D); 3: a folha
        /// com as lentes dos ícones do quadro, uma célula para cada (lentes_na_ui)
        alvos: [Option<Alvo>; 4],
        dev: Option<ID3D11Device>,
        snmax: f32,
    }
    static G: Global<Option<Gpu>> = Global::new(None);

    type D3DCompileFn = unsafe extern "system" fn(*const core::ffi::c_void, usize, PCSTR, *const core::ffi::c_void, *mut core::ffi::c_void, PCSTR, PCSTR, u32, u32, *mut Option<ID3DBlob>, *mut Option<ID3DBlob>) -> HRESULT;

    /// compila um ponto de entrada do HLSL acima pelo d3dcompiler_47.dll do Windows (sem mexer nas features do crate)
    fn compilar(entrada: &str, perfil: &str) -> Result<Vec<u8>> {
        static FN: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
        let f = FN.get_or_init(|| unsafe {
            let m = LoadLibraryW(w!("d3dcompiler_47.dll")).ok()?;
            GetProcAddress(m, s!("D3DCompile")).map(|p| p as usize)
        });
        let Some(f) = *f else {
            log!("vidro GPU: d3dcompiler_47.dll indisponível");
            return Err(E_FAIL.into());
        };
        let comp: D3DCompileFn = unsafe { std::mem::transmute(f) };
        let e = std::ffi::CString::new(entrada).unwrap();
        let p = std::ffi::CString::new(perfil).unwrap();
        let (mut code, mut err): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
        // D3DCOMPILE_OPTIMIZATION_LEVEL3 (1 << 15)
        let hr = unsafe { comp(HLSL.as_ptr() as *const _, HLSL.len(), s!("vidro.hlsl"), std::ptr::null(), std::ptr::null_mut(), PCSTR(e.as_ptr() as *const u8), PCSTR(p.as_ptr() as *const u8), 1 << 15, 0, &mut code, &mut err) };
        if hr.is_err() {
            if let Some(er) = err {
                let msg = unsafe { std::slice::from_raw_parts(er.GetBufferPointer() as *const u8, er.GetBufferSize()) };
                log!("vidro GPU: {entrada} não compilou: {}", String::from_utf8_lossy(msg).trim());
            }
            return Err(hr.into());
        }
        let code = code.ok_or(Error::from(E_FAIL))?;
        Ok(unsafe { std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()) }.to_vec())
    }
    /// o máximo do perfil de Snell (o mesmo cálculo do snell_at), para normalizar o desvio em 0..1
    fn snell_max() -> f32 {
        let (n, k) = (1.5f32, 2.5f32);
        (0..=256)
            .map(|i| {
                let x = (i as f32 / 256.0).max(1e-4);
                let u = 1.0 - x;
                let slope = u * u * u / (1.0 - u * u * u * u).max(1e-6).powf(0.75) * k;
                let th = slope.atan();
                (th - (th.sin() / n).asin()).tan()
            })
            .fold(0f32, f32::max)
            .max(1e-3)
    }
    fn preparar(d3d: &ID3D11Device) -> Result<()> {
        let g = G.get().get_or_insert_with(Gpu::default);
        if g.dev.as_ref() == Some(d3d) && g.vidro.is_some() {
            return Ok(());
        }
        *g = Gpu::default();
        let t0 = std::time::Instant::now();
        unsafe {
            let mut vs = None;
            d3d.CreateVertexShader(&compilar("vs", "vs_4_0")?, None, Some(&mut vs))?;
            let ps = |e: &str| -> Result<Option<ID3D11PixelShader>> {
                let mut p = None;
                d3d.CreatePixelShader(&compilar(e, "ps_4_0")?, None, Some(&mut p))?;
                Ok(p)
            };
            g.down = ps("ps_down")?;
            g.blur = ps("ps_blur")?;
            g.vidro = ps("ps_vidro")?;
            g.vs = vs;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            d3d.CreateSamplerState(&sd, Some(&mut g.samp))?;
            let bd = D3D11_BUFFER_DESC { ByteWidth: 128, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            d3d.CreateBuffer(&bd, None, Some(&mut g.cb))?;
        }
        g.snmax = snell_max();
        g.dev = Some(d3d.clone());
        log!("vidro GPU: shaders prontos em {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
        Ok(())
    }
    /// uma textura de trabalho de pelo menos w x h (cresce em degraus de 64 px: a animação de um painel não recria)
    fn alvo(d3d: &ID3D11Device, i: usize, w: u32, h: u32, com_bmp: bool) -> Result<&'static Alvo> {
        let g = G.get().as_mut().ok_or(Error::from(E_FAIL))?;
        let serve = matches!(&g.alvos[i], Some(a) if a.w >= w && a.h >= h);
        if !serve {
            let (aw, ah) = ((w + 63) / 64 * 64, (h + 63) / 64 * 64);
            let (aw, ah) = match &g.alvos[i] {
                Some(a) => (aw.max(a.w), ah.max(a.h)),
                None => (aw, ah),
            };
            let desc = D3D11_TEXTURE2D_DESC {
                Width: aw,
                Height: ah,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                ..Default::default()
            };
            unsafe {
                let mut tex = None;
                d3d.CreateTexture2D(&desc, None, Some(&mut tex))?;
                let tex: ID3D11Texture2D = tex.ok_or(Error::from(E_FAIL))?;
                let (mut rtv, mut srv) = (None, None);
                d3d.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
                d3d.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                let bmp = if com_bmp {
                    let util = rg().util.as_ref().ok_or(Error::from(E_FAIL))?;
                    let sf: IDXGISurface = tex.cast()?;
                    let bp = D2D1_BITMAP_PROPERTIES1 { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, colorContext: std::mem::ManuallyDrop::new(None) };
                    Some(util.CreateBitmapFromDxgiSurface(&sf, Some(&bp))?)
                } else {
                    None
                };
                g.alvos[i] = Some(Alvo { tex, rtv: rtv.ok_or(Error::from(E_FAIL))?, srv: srv.ok_or(Error::from(E_FAIL))?, w: aw, h: ah, bmp, bmp_ui: None });
            }
        }
        Ok(g.alvos[i].as_ref().unwrap())
    }
    unsafe fn passada(ctx: &ID3D11DeviceContext, ps: &ID3D11PixelShader, src: &ID3D11ShaderResourceView, dst: &Alvo, w: u32, h: u32, k: &[[f32; 4]; 8]) {
        passada_em(ctx, ps, src, dst, [0, 0, w, h], k);
    }
    /// a passada só no retângulo [x, y, w, h] do alvo
    unsafe fn passada_em(ctx: &ID3D11DeviceContext, ps: &ID3D11PixelShader, src: &ID3D11ShaderResourceView, dst: &Alvo, [x, y, w, h]: [u32; 4], k: &[[f32; 4]; 8]) {
        let g = G.get().as_ref().unwrap();
        ctx.OMSetRenderTargets(Some(&[None]), None); // a entrada pode ter sido o alvo da passada anterior
        ctx.UpdateSubresource(g.cb.as_ref().unwrap(), 0, None, k.as_ptr() as *const _, 0, 0);
        ctx.PSSetShaderResources(0, Some(&[Some(src.clone())]));
        ctx.OMSetRenderTargets(Some(&[Some(dst.rtv.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: x as f32, TopLeftY: y as f32, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
        ctx.PSSetShader(ps, None);
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
    }
    /// a lente e o material de uma peça w x h px: o que muda com o tamanho dela e com os ajustes
    struct Lente {
        dmax: f32,
        bezel: f32,
        kk: f32,
        lente: [f32; 4],
        lupa: f32,
        lupa_teto: f32,
        /// a folga do recorte em volta da peça (desfoque + desvio da lente + lupa)
        m: f32,
    }
    fn lente_de(w: f32, h: f32, sigma: f32, bezel: f32, dmax: f32, cromatico: bool) -> Lente {
        let k = current().refraction.clamp(0.0, 1.0);
        // vidro_lente=1: o material do rust-glass por cima da lente (arco-íris contínuo, borda e fio com cor)
        let lente_on = crate::shell::setting("vidro_lente", "1") == "1";
        let lente = if lente_on { [1.0f32, 0.14, 0.22, 0.18] } else { [0.0f32; 4] };
        let kk = if cromatico { 0.06f32 } else if lente_on { 0.05 } else { 0.0 };
        // comparado com o Dock da Apple a lente do D2D dobrava demais: metade do desvio, faixa 30 % mais estreita
        let (dmax, bezel) = (dmax * 0.45, bezel * 0.7);
        // a lupa do miolo: lê um pouco para o centro (aumenta), no máximo 5 % do lado menor
        let lupa = 0.010 * (0.4 + k);
        let lupa_teto = 0.05 * w.min(h);
        let m = (3.0 * sigma + dmax * (1.0 + kk) + lupa_teto + 2.0).ceil();
        Lente { dmax, bezel, kk, lente, lupa, lupa_teto, m }
    }
    /// reduz o recorte [x0, y0, rw, rh] da tela montada (1x, 1/2 ou 1/4, conforme o desfoque) e desfoca: o resultado
    /// fica no alvo 0. Devolve a redução e (1/largura, 1/altura, px usados) do alvo, para a passada final
    #[allow(clippy::too_many_arguments)]
    unsafe fn desfocar(d3d: &ID3D11Device, ctx: &ID3D11DeviceContext, tela_srv: &ID3D11ShaderResourceView, x0: f32, y0: f32, rw: f32, rh: f32, sigma: f32, tw: f32, th: f32) -> Result<(f32, [f32; 4])> {
        // a redução conforme o desfoque: o gaussiano grande fica barato e sem degraus
        let ds = if sigma < 3.0 {
            1.0f32
        } else if sigma < 14.0 {
            2.0
        } else {
            4.0
        };
        let (bw, bh) = ((rw / ds).ceil().max(1.0) as u32, (rh / ds).ceil().max(1.0) as u32);
        // a média de caixa já desfoca um pouco (variância (ds² - 1) / 12): o gaussiano faz só o resto
        let sd = ((sigma * sigma - (ds * ds - 1.0) / 12.0).max(0.0)).sqrt() / ds;
        let pares = if sd < 0.3 { 0.0 } else { (3.0 * sd).ceil().min(63.0) };
        *BLUR_UI.get() = None;
        let a0 = alvo(d3d, 0, bw, bh, false)?;
        let a1 = alvo(d3d, 1, bw, bh, false)?;
        let g = G.get().as_ref().ok_or(Error::from(E_FAIL))?;
        let z = [0f32; 4];
        ctx.IASetInputLayout(None);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(g.vs.as_ref().unwrap(), None);
        ctx.PSSetSamplers(0, Some(&[g.samp.clone()]));
        ctx.PSSetConstantBuffers(0, Some(&[g.cb.clone()]));
        passada(ctx, g.down.as_ref().unwrap(), tela_srv, a0, bw, bh, &[[x0, y0, ds, 0.0], [1.0 / tw, 1.0 / th, 0.0, 0.0], z, z, z, z, z, z]);
        let (aw, ah) = (a0.w as f32, a0.h as f32);
        let inv = [1.0 / aw, 1.0 / ah, bw as f32, bh as f32];
        passada(ctx, g.blur.as_ref().unwrap(), &a0.srv, a1, bw, bh, &[[1.0, 0.0, sd, pares], inv, z, z, z, z, z, z]);
        passada(ctx, g.blur.as_ref().unwrap(), &a1.srv, a0, bw, bh, &[[0.0, 1.0, sd, pares], inv, z, z, z, z, z, z]);
        Ok((ds, inv))
    }
    /// as constantes da passada final de uma peça w x h px: (dx, dy) = onde ela começa no recorte desfocado
    #[allow(clippy::too_many_arguments)]
    fn constantes_vidro(w: f32, h: f32, rad: f32, px: f32, q: &Lente, dx: f32, dy: f32, ds: f32, inv: [f32; 4], brilho: bool, snmax: f32) -> [[f32; 4]; 8] {
        let fio = comum::vidro::contorno();
        let escuro = ui::dark();
        let ganho = if brilho { (if escuro { 0.75 } else { 0.85 }) * fio } else { 0.0 };
        let faixa = 3.0 * px;
        // dockLight: saturação 1,8, +0,08, luma 0,30..0,77; dockDark: saturação 1,6, luma 0,08..0,65
        // claro medido contra um print do macOS 26 (MacStories, tema claro) no mesmo papel de parede: sobre um azul-marinho
        // o corpo do Dock dele fica (52,64,165); com saturação 1,8 e +0,08 o nosso ficava (101,98,188), lilás e leitoso
        let (sat, clarear, lmin, lmax) = if escuro { (1.6f32, 0.0f32, 0.08f32, 0.65f32) } else { (1.3, 0.01, 0.23, 0.78) };
        // ícone: o mesmo material do Dock, um pouco mais claro (no Clear do macOS 26 o corpo do ícone é quase tão
        // transparente quanto o Dock; escurecer deixava os ícones pesados)
        let icone = ICONE.load(Ordering::Relaxed);
        // diag_vidro_claro=sat,clarear,lmin,lmax,curva: troca o material do claro na hora (para medir contra prints do Mac)
        let diag: Vec<f32> = if escuro { Vec::new() } else { crate::shell::setting("diag_vidro_claro", "").split(',').filter_map(|v| v.trim().parse().ok()).collect() };
        let (sat, clarear, lmin, lmax, curva) = if !icone && diag.len() >= 5 {
            (diag[0], diag[1], diag[2], diag[3], diag[4])
        } else if !icone {
            (sat, clarear, lmin, lmax, 0.5f32)
        } else if escuro {
            (1.6, 0.03, 0.12, 0.66, 0.5)
        } else {
            (1.8, 0.10, 0.34, 0.80, 0.5)
        };
        // o slider de transparência (vidro_tinta) também vale aqui: o material do Dock da Apple puxa a luz do fundo para
        // 0,30..0,77 no claro, e num papel de parede escuro isso virava um véu leitoso por cima mesmo com o slider no
        // máximo. 50 % (o padrão) é o material inteiro; 0 deixa um quarto dele (como o véu branco do vidro comum)
        let mk = (2.0 * crate::backdrop::current().tint_k).clamp(0.25, 1.0);
        let (sat, clarear, lmin, lmax) = (1.0 + (sat - 1.0) * mk, clarear * mk, lmin * mk, 1.0 + (lmax - 1.0) * mk);
        [[w, h, rad, q.bezel], [q.dmax, snmax, q.kk, sat], [dx, dy, ds, q.lupa], inv, [px, ganho, clarear, faixa], [-1.0, -1.0, q.lupa_teto, curva], [lmin, lmax, if icone { 1.0 } else { 0.0 }, 5.0], [q.lente[0], 0.0, q.lente[2], 0.0]]
    }
    /// o desfoque guardado no alvo 0 para as lentes_na_ui deste quadro: a textura da tela, o sigma, o recorte (px da
    /// tela montada), a redução e o inv do alvo. Qualquer outro desfoque (o vidro de trás) o apaga
    #[derive(Clone, Copy)]
    struct BlurUi {
        tex: usize,
        sigma: f32,
        r: [f32; 4],
        ds: f32,
        inv: [f32; 4],
    }
    static BLUR_UI: Global<Option<BlurUi>> = Global::new(None);
    /// a área (px da tela montada) que o primeiro desfoque do quadro cobre, para as lentes seguintes aproveitarem
    static AREA_UI: Global<Option<[f32; 4]>> = Global::new(None);
    /// começo de um quadro dos ícones: esquece o desfoque anterior (a tela montada pode ter mudado) e guarda a área
    /// que as lentes deste quadro vão ler
    pub fn lentes_quadro(area: Option<[f32; 4]>) {
        *BLUR_UI.get() = None;
        *AREA_UI.get() = area;
        *FOLHA.get() = Folha::NOVA;
    }
    /// Onde entra a próxima lente na folha do quadro (alvo 3): prateleiras da esquerda para a direita. O D2D guarda os
    /// desenhos até o EndDraw; com cada lente numa célula própria nenhuma passada reescreve o que ele ainda vai ler, e o
    /// Flush por ícone (que parava o Dock ao passar o mouse) deixa de ser preciso
    #[derive(Clone, Copy)]
    struct Folha {
        x: u32,
        y: u32,
        alto: u32,
    }
    const FOLHA_W: u32 = 2048;
    const FOLHA_H: u32 = 4096;
    impl Folha {
        const NOVA: Folha = Folha { x: 0, y: 0, alto: 0 };
        /// o canto de uma célula w x h; None = a folha encheu
        fn por(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
            let (x, y, alto) = if self.x > 0 && self.x + w > FOLHA_W { (0, self.y + self.alto, 0) } else { (self.x, self.y, self.alto) };
            if y > 0 && y + h > FOLHA_H {
                return None;
            }
            *self = Folha { x: x + w, y, alto: alto.max(h) };
            Some((x, y))
        }
    }
    static FOLHA: Global<Folha> = Global::new(Folha::NOVA);
    /// a lente de um ícone de vidro desenhada na própria janela dos ícones (lentes_na_ui)
    pub struct LenteUi {
        /// onde fica no dc (DIPs do dc)
        pub dest: RectF,
        /// onde fica na tela montada (px, origem em rg.mon) e o tamanho em px
        pub sx: f32,
        pub sy: f32,
        pub w: f32,
        pub h: f32,
        pub rad: f32,
    }
    /// As lentes dos ícones de vidro (Dock, Transparente/Tingido) desenhadas no dc da própria janela dos ícones (o
    /// mesmo dispositivo D3D do vidro real, comum::gpu): na janela de trás do Dock elas chegavam à tela num quadro e os
    /// ícones noutro, e ao ampliar a lente aparecia fora do lugar como uma caixa em volta do ícone. Um desfoque só para
    /// todas (o recorte que cobre as lentes), depois a passada final de cada uma. false = não deu (sem lentes)
    pub unsafe fn lentes_na_ui(dc: &ID2D1DeviceContext, lentes: &[LenteUi], px: f32, cromatico: bool) -> bool {
        if !ligado() || lentes.is_empty() {
            return false;
        }
        let t0 = std::time::Instant::now();
        let r = rg();
        if !r.active {
            return false;
        }
        let (Some(d3d), Some(ctx), Some(tex)) = (r.d3d.clone(), r.ctx.clone(), r.tex.clone()) else { return false };
        let s = current();
        let k = s.refraction.clamp(0.0, 1.0);
        let sigma = (0.6 + 11.0 * s.tint_k).max(4.0) * px;
        ICONE.store(true, Ordering::Relaxed);
        let res = (|| -> Result<()> {
            preparar(&d3d).map_err(|e| {
                desistir("preparar os shaders", &e);
                e
            })?;
            let g = G.get().as_mut().ok_or(Error::from(E_FAIL))?;
            if g.tela.as_ref().map(|(t, _)| t != &tex).unwrap_or(true) {
                let mut srv = None;
                d3d.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                g.tela = Some((tex.clone(), srv.ok_or(Error::from(E_FAIL))?));
            }
            let tela_srv = g.tela.as_ref().unwrap().1.clone();
            let qs: Vec<Lente> = lentes
                .iter()
                .map(|l| {
                    let hh = l.w.min(l.h);
                    lente_de(l.w, l.h, sigma, hh * 0.50, hh * 1.30 * (0.4 + k), cromatico)
                })
                .collect();
            // o recorte que cobre todas as lentes, com a folga de cada uma
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for (l, q) in lentes.iter().zip(&qs) {
                x0 = x0.min(l.sx - q.m);
                y0 = y0.min(l.sy - q.m);
                x1 = x1.max(l.sx + l.w + q.m);
                y1 = y1.max(l.sy + l.h + q.m);
            }
            // o desfoque deste quadro ainda cobre tudo (mesma tela montada, mesmo sigma): só a passada final
            let bu = *BLUR_UI.get();
            let vale = bu.filter(|b| b.tex == tex.as_raw() as usize && b.sigma == sigma && b.r[0] <= x0 && b.r[1] <= y0 && b.r[2] >= x1 && b.r[3] >= y1);
            let (x0, y0, ds, inv) = match vale {
                Some(b) => (b.r[0], b.r[1], b.ds, b.inv),
                None => {
                    // a primeira lente do quadro: desfoca a área toda que as próximas vão usar (a faixa do Dock)
                    let a = (*AREA_UI.get()).unwrap_or([x0, y0, x1, y1]);
                    let (x0, y0, x1, y1) = (x0.min(a[0]).floor(), y0.min(a[1]).floor(), x1.max(a[2]).ceil(), y1.max(a[3]).ceil());
                    let (ds, inv) = desfocar(&d3d, &ctx, &tela_srv, x0, y0, x1 - x0, y1 - y0, sigma, r.tex_w as f32, r.tex_h as f32)?;
                    *BLUR_UI.get() = Some(BlurUi { tex: tex.as_raw() as usize, sigma, r: [x0, y0, x1, y1], ds, inv });
                    (x0, y0, ds, inv)
                }
            };
            for (l, q) in lentes.iter().zip(&qs) {
                let (wc, hc) = (l.w.ceil().max(1.0) as u32, l.h.ceil().max(1.0) as u32);
                // 1 px transparente em volta: o filtro linear não puxa a lente vizinha
                let (cw, ch) = (wc + 2, hc + 2);
                let (x, y) = match FOLHA.get().por(cw, ch) {
                    Some(c) => c,
                    None => {
                        // encheu: entrega as lentes já desenhadas antes de reescrever a folha
                        dc.Flush(None, None)?;
                        *FOLHA.get() = Folha::NOVA;
                        FOLHA.get().por(cw, ch).ok_or(Error::from(E_FAIL))?
                    }
                };
                alvo(&d3d, 3, (x + cw).max(FOLHA_W), (y + ch).max(512), false)?;
                let bmp = bitmap_ui(3, dc)?;
                let g = G.get().as_ref().ok_or(Error::from(E_FAIL))?;
                let (a0, out) = (g.alvos[0].as_ref().ok_or(Error::from(E_FAIL))?, g.alvos[3].as_ref().ok_or(Error::from(E_FAIL))?);
                let mut c = constantes_vidro(l.w, l.h, l.rad, px, q, l.sx - x0, l.sy - y0, ds, inv, false, g.snmax);
                let (fx, fy) = ((x + 1) as f32, (y + 1) as f32);
                (c[7][1], c[7][3]) = (fx, fy);
                passada_em(&ctx, g.vidro.as_ref().unwrap(), &a0.srv, out, [x, y, cw, ch], &c);
                ctx.OMSetRenderTargets(Some(&[None]), None);
                dc.DrawBitmap(&bmp, Some(&l.dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, Some(&rf(fx, fy, fx + l.w, fy + l.h)), None);
            }
            Ok(())
        })();
        ICONE.store(false, Ordering::Relaxed);
        match res {
            Ok(()) => {
                N.fetch_add(lentes.len() as i32, Ordering::Relaxed);
                US.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                true
            }
            Err(e) => {
                desistir("desenhar as lentes dos ícones", &e);
                false
            }
        }
    }
    /// o bitmap do alvo `i` no dc de outra janela (o mesmo dispositivo D3D, outro dispositivo D2D); refeito quando o
    /// alvo ou o dc mudam
    fn bitmap_ui(i: usize, dc: &ID2D1DeviceContext) -> Result<ID2D1Bitmap1> {
        let g = G.get().as_mut().ok_or(Error::from(E_FAIL))?;
        let a = g.alvos[i].as_mut().ok_or(Error::from(E_FAIL))?;
        if let Some((d, b)) = &a.bmp_ui {
            if d == dc {
                return Ok(b.clone());
            }
        }
        let sf: IDXGISurface = a.tex.cast()?;
        let bp = D2D1_BITMAP_PROPERTIES1 { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, colorContext: std::mem::ManuallyDrop::new(None) };
        let b = unsafe { dc.CreateBitmapFromDxgiSurface(&sf, Some(&bp))? };
        a.bmp_ui = Some((dc.clone(), b.clone()));
        Ok(b)
    }
    /// o shader está pedido nos ajustes e ainda não falhou nesta sessão
    pub fn ligado() -> bool {
        current().gpu && !FALHOU.load(Ordering::Relaxed)
    }
    fn desistir(onde: &str, e: &Error) {
        if !FALHOU.swap(true, Ordering::SeqCst) {
            let perdido = rg().d3d.as_ref().map(|d| unsafe { d.GetDeviceRemovedReason() }.is_err()).unwrap_or(false);
            log!("vidro GPU: {onde} falhou ({:08X} {}){}; volta ao vidro do D2D até reiniciar o Shell", e.code().0 as u32, e.message(), if perdido { " [dispositivo perdido]" } else { "" });
        }
        *G.get() = None;
    }
    /// o Shell reiniciou o vidro (ShellReiniciarVidro) ou o ajuste foi religado: tenta o shader de novo
    pub fn reiniciar() {
        FALHOU.store(false, Ordering::SeqCst);
        *G.get() = None;
    }
    /// Desenha o vidro de uma peça em (ox, oy) do dc: o fundo da tela em [sx, sy, sx + w, sy + h]. false = não deu
    /// (quem chamou segue pela cadeia do D2D)
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn desenhar(dc: &ID2D1DeviceContext, ox: f32, oy: f32, sx: f32, sy: f32, w: f32, h: f32, rad: f32, px: f32, sigma: f32, bezel: f32, dmax: f32, brilho: bool, cromatico: bool) -> bool {
        if !ligado() {
            return false;
        }
        let t0 = std::time::Instant::now();
        let r = rg();
        let (Some(d3d), Some(ctx), Some(tex)) = (r.d3d.clone(), r.ctx.clone(), r.tex.clone()) else { return false };
        let res = (|| -> Result<()> {
            preparar(&d3d).map_err(|e| {
                desistir("preparar os shaders", &e);
                e
            })?;
            let g = G.get().as_mut().ok_or(Error::from(E_FAIL))?;
            if g.tela.as_ref().map(|(t, _)| t != &tex).unwrap_or(true) {
                let mut srv = None;
                d3d.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                g.tela = Some((tex.clone(), srv.ok_or(Error::from(E_FAIL))?));
            }
            let tela_srv = g.tela.as_ref().unwrap().1.clone();
            let (wc, hc) = (w.ceil().max(1.0) as u32, h.ceil().max(1.0) as u32);
            let q = lente_de(w, h, sigma, bezel, dmax, cromatico);
            // o recorte da tela atrás da peça, com folga para o desfoque e para o desvio da lente
            let (x0, y0) = ((sx - q.m).floor(), (sy - q.m).floor());
            let (rw, rh) = ((sx + w + q.m).ceil() - x0, (sy + h + q.m).ceil() - y0);
            let (ds, inv) = desfocar(&d3d, &ctx, &tela_srv, x0, y0, rw, rh, sigma, r.tex_w as f32, r.tex_h as f32)?;
            let out = alvo(&d3d, 2, wc, hc, true)?;
            let g = G.get().as_ref().ok_or(Error::from(E_FAIL))?;
            let a0 = g.alvos[0].as_ref().ok_or(Error::from(E_FAIL))?;
            passada(&ctx, g.vidro.as_ref().unwrap(), &a0.srv, out, wc, hc, &constantes_vidro(w, h, rad, px, &q, sx - x0, sy - y0, ds, inv, brilho, g.snmax));
            ctx.OMSetRenderTargets(Some(&[None]), None);
            let bmp = out.bmp.as_ref().ok_or(Error::from(E_FAIL))?;
            dc.DrawBitmap(bmp, Some(&rf(ox, oy, ox + wc as f32, oy + hc as f32)), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, Some(&rf(0.0, 0.0, wc as f32, hc as f32)), None);
            // o D2D guarda os desenhos até o EndDraw; a próxima peça reescreve a mesma textura: entrega esta já
            dc.Flush(None, None)?;
            Ok(())
        })();
        match res {
            Ok(()) => {
                N.fetch_add(1, Ordering::Relaxed);
                US.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                true
            }
            Err(e) => {
                desistir("desenhar a peça", &e);
                false
            }
        }
    }

    #[cfg(test)]
    mod folha_tests {
        use super::*;

        #[test]
        fn cells_never_overlap_and_a_full_sheet_asks_for_a_flush() {
            let mut f = Folha::NOVA;
            let mut v: Vec<[u32; 4]> = Vec::new();
            // tamanhos da ampliação: cada ícone com o seu
            for i in 0..60u32 {
                let (w, h) = (70 + (i * 37) % 90, 70 + (i * 53) % 90);
                let (x, y) = f.por(w, h).expect("cabe");
                assert!(x + w <= FOLHA_W && y + h <= FOLHA_H);
                for o in &v {
                    assert!(x >= o[0] + o[2] || o[0] >= x + w || y >= o[1] + o[3] || o[1] >= y + h, "{:?} sobre {o:?}", [x, y, w, h]);
                }
                v.push([x, y, w, h]);
            }
            while f.por(300, 300).is_some() {}
            f = Folha::NOVA;
            assert_eq!(f.por(300, 300), Some((0, 0)));
            // maior que a folha: ainda entra, sozinha
            f = Folha::NOVA;
            assert_eq!(f.por(FOLHA_W + 8, FOLHA_H + 8), Some((0, 0)));
        }

        /// precisa de placa de vídeo e troca o estado global do vidro: rode sozinho
        /// (cargo test -p wacos-shell icon_lens_sheet -- --ignored --nocapture)
        #[test]
        #[ignore]
        fn icon_lens_sheet_draws_the_same_pixels_as_one_flush_per_icon() {
            unsafe {
                let d3d = comum::gpu::criar_na_tela().expect("d3d11");
                let ctx = d3d.GetImmediateContext().unwrap();
                let (tw, th, ow, oh) = (2560u32, 1440u32, 1600u32, 200u32);
                let px: Vec<u32> = (0..tw * th).map(|i| { let (x, y) = (i % tw, i / tw); 0xFF000000 | ((x * 7 + y * 3) % 256) << 16 | ((x / 9 * 40 + y) % 256) << 8 | (y * 5 % 256) }).collect();
                let textura = |w: u32, h: u32, usage, bind: u32, cpu: u32, ini: Option<&[u32]>| {
                    let d = D3D11_TEXTURE2D_DESC { Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage, BindFlags: bind, CPUAccessFlags: cpu, ..Default::default() };
                    let sub = ini.map(|p| D3D11_SUBRESOURCE_DATA { pSysMem: p.as_ptr() as *const _, SysMemPitch: w * 4, SysMemSlicePitch: 0 });
                    let mut t = None;
                    d3d.CreateTexture2D(&d, sub.as_ref().map(|s| s as *const _), Some(&mut t)).unwrap();
                    t.unwrap()
                };
                let rt_srv = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32;
                let tela = textura(tw, th, D3D11_USAGE_DEFAULT, rt_srv, 0, Some(&px));
                let saida = textura(ow, oh, D3D11_USAGE_DEFAULT, rt_srv, 0, None);
                let volta = textura(ow, oh, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, None);
                let dxgi: IDXGIDevice = d3d.cast().unwrap();
                let dc = D2D1CreateDevice(&dxgi, None).unwrap().CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE).unwrap();
                let bp = D2D1_BITMAP_PROPERTIES1 { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET, colorContext: std::mem::ManuallyDrop::new(None) };
                dc.SetTarget(&dc.CreateBitmapFromDxgiSurface(&saida.cast::<IDXGISurface>().unwrap(), Some(&bp)).unwrap());
                let r = rg();
                (r.d3d, r.ctx, r.tex, r.tex_w, r.tex_h, r.active) = (Some(d3d.clone()), Some(ctx.clone()), Some(tela), tw, th, true);
                STYLE.get().gpu = true;
                STYLE.get().real = true;
                assert!(ligado());
                let lentes: Vec<LenteUi> = (0..18)
                    .map(|i| {
                        let (x, w) = (10.0 + i as f32 * 86.0, 60.0 + (i % 5) as f32 * 5.3);
                        LenteUi { dest: rf(x, 20.0, x + w, 20.0 + w), sx: 300.0 + x, sy: 1200.0, w, h: w, rad: w * 0.225 }
                    })
                    .collect();
                let mut quadro = |por_icone: bool| {
                    dc.BeginDraw();
                    dc.Clear(None);
                    lentes_quadro(Some([300.0, 1190.0, 1900.0, 1400.0]));
                    for l in &lentes {
                        assert!(lentes_na_ui(&dc, std::slice::from_ref(l), 1.5, false));
                        if por_icone {
                            dc.Flush(None, None).unwrap();
                            *FOLHA.get() = Folha::NOVA;
                        }
                    }
                    dc.EndDraw(None, None).unwrap();
                };
                let ler = || {
                    ctx.CopyResource(&volta, &saida);
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    ctx.Map(&volta, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
                    let v: Vec<u8> = (0..oh).flat_map(|y| std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), ow as usize * 4).to_vec()).collect();
                    ctx.Unmap(&volta, 0);
                    v
                };
                quadro(true);
                let antes = ler();
                quadro(false);
                let agora = ler();
                assert!(antes.iter().any(|&b| b != 0), "nada desenhado");
                let pior = antes.iter().zip(&agora).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                assert!(pior <= 1, "diferença de {pior}");
                for modo in [true, false, true, false] {
                    let t = std::time::Instant::now();
                    for _ in 0..200 {
                        quadro(modo);
                    }
                    let cpu = t.elapsed().as_secs_f64() * 5.0;
                    ler();
                    println!("{}: {cpu:.2} ms de CPU, {:.2} ms com a GPU, por quadro", if modo { "flush por ícone" } else { "folha" }, t.elapsed().as_secs_f64() * 5.0);
                }
            }
        }
    }
}
