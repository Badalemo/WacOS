//! src\tools\svg2png.cpp: converte um .svg em .png quadrado (Direct2D ID2D1SvgDocument + WIC), sem nada instalado.
//! Usado por tools\icones-mactahoe.ps1 para montar icones\tahoe a partir do tema MacTahoe (SVG).
//!   svg2png entrada.svg saida.png [tamanho=512] [escala=1]  (escala < 1: o desenho menor, centrado, com margem)
use comum::windows::core::*;
use comum::windows::Foundation::Numerics::Matrix3x2;
use comum::windows::Win32::Foundation::GENERIC_WRITE;
use comum::windows::Win32::Graphics::Direct2D::Common::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use comum::windows::Win32::Graphics::Imaging::*;
use comum::windows::Win32::System::Com::*;
use comum::windows::Win32::UI::Shell::SHCreateStreamOnFileEx;

fn main() {
    std::process::exit(run());
}
fn run() -> i32 {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("uso: svg2png entrada.svg saida.png [tamanho]");
        return 2;
    }
    let size: u32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(512);
    let mut k: f32 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    if k <= 0.0 || k > 1.0 {
        k = 1.0;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(wic) = CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) else { return 3 };
        let Ok(d2d) = D2D1CreateFactory::<ID2D1Factory1>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else { return 3 };
        let Ok(bmp) = wic.CreateBitmap(size, size, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad) else { return 4 };
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            ..Default::default()
        };
        let Ok(rt) = d2d.CreateWicBitmapRenderTarget(&bmp, &props) else { return 4 };
        let Ok(dc) = rt.cast::<ID2D1DeviceContext5>() else {
            eprintln!("sem ID2D1DeviceContext5 (SVG)");
            return 5;
        };
        let Ok(inp) = SHCreateStreamOnFileEx(&HSTRING::from(a[1].as_str()), STGM_READ.0, 0, false, None) else {
            eprintln!("nao abriu {}", a[1]);
            return 6;
        };
        let svg = match dc.CreateSvgDocument(&inp, D2D_SIZE_F { width: size as f32, height: size as f32 }) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("SVG invalido (0x{:08X}): {}", e.code().0 as u32, a[1]);
                return 7;
            }
        };
        // o viewBox do arquivo vira o quadrado inteiro: sem viewBox, ele sai da largura/altura do arquivo; depois
        // largura e altura viram o tamanho pedido (senão o desenho fica no tamanho original, ex. 16 px)
        let root = svg.GetRoot().ok();
        if let Some(root) = root {
            let mut vb = D2D1_SVG_VIEWBOX::default();
            let sz = std::mem::size_of::<D2D1_SVG_VIEWBOX>() as u32;
            let has = root.IsAttributeSpecified(w!("viewBox"), None).as_bool()
                && root.GetAttributeValue2(w!("viewBox"), D2D1_SVG_ATTRIBUTE_POD_TYPE_VIEWBOX, &mut vb as *mut _ as *mut _, sz).is_ok()
                && vb.width > 0.0;
            if !has {
                let mut wl = D2D1_SVG_LENGTH { value: 0.0, units: D2D1_SVG_LENGTH_UNITS_NUMBER };
                let mut hl = wl;
                let ls = std::mem::size_of::<D2D1_SVG_LENGTH>() as u32;
                let _ = root.GetAttributeValue2(w!("width"), D2D1_SVG_ATTRIBUTE_POD_TYPE_LENGTH, &mut wl as *mut _ as *mut _, ls);
                let _ = root.GetAttributeValue2(w!("height"), D2D1_SVG_ATTRIBUTE_POD_TYPE_LENGTH, &mut hl as *mut _ as *mut _, ls);
                if wl.value > 0.0 && hl.value > 0.0 && wl.units == D2D1_SVG_LENGTH_UNITS_NUMBER {
                    vb = D2D1_SVG_VIEWBOX { x: 0.0, y: 0.0, width: wl.value, height: hl.value };
                    let _ = root.SetAttributeValue2(w!("viewBox"), D2D1_SVG_ATTRIBUTE_POD_TYPE_VIEWBOX, &vb as *const _ as *const _, sz);
                }
            }
            let l = D2D1_SVG_LENGTH { value: size as f32, units: D2D1_SVG_LENGTH_UNITS_NUMBER };
            let ls = std::mem::size_of::<D2D1_SVG_LENGTH>() as u32;
            let _ = root.SetAttributeValue2(w!("width"), D2D1_SVG_ATTRIBUTE_POD_TYPE_LENGTH, &l as *const _ as *const _, ls);
            let _ = root.SetAttributeValue2(w!("height"), D2D1_SVG_ATTRIBUTE_POD_TYPE_LENGTH, &l as *const _ as *const _, ls);
        }
        dc.BeginDraw();
        dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        let c = size as f32 / 2.0;
        // escala k em volta do centro
        dc.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: c - k * c, M32: c - k * c });
        dc.DrawSvgDocument(&svg);
        dc.SetTransform(&Matrix3x2::identity());
        if let Err(e) = dc.EndDraw(None, None) {
            eprintln!("desenho falhou (0x{:08X})", e.code().0 as u32);
            return 8;
        }
        let gravar = || -> Result<()> {
            let out = wic.CreateStream()?;
            if out.InitializeFromFilename(&HSTRING::from(a[2].as_str()), GENERIC_WRITE.0).is_err() {
                eprintln!("nao gravou {}", a[2]);
                return Err(Error::empty());
            }
            let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            enc.Initialize(&out, WICBitmapEncoderNoCache)?;
            let mut fr = None;
            enc.CreateNewFrame(&mut fr, std::ptr::null_mut())?;
            let fr = fr.ok_or(Error::empty())?;
            fr.Initialize(None)?;
            fr.SetSize(size, size)?;
            // PNG com alfa direto (não pré-multiplicado): converte antes de gravar
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(&bmp, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let mut f2 = GUID_WICPixelFormat32bppBGRA;
            fr.SetPixelFormat(&mut f2)?;
            fr.WriteSource(&conv, std::ptr::null())?;
            fr.Commit()?;
            enc.Commit()
        };
        if gravar().is_err() {
            return 9;
        }
    }
    0
}
