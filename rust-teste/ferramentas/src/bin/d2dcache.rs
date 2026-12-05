//! teste do vazamento de memória (04/12/2026): o cache de texturas do Direct2D cresce com camadas e efeitos de
//! tamanhos que mudam a cada quadro? Mede a memória de vídeo do processo e a memória privada.
//!   d2dcache.exe [modo]   modo: camadas | alvos | efeitos
use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::Common::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::Dxgi::Common::*;
use comum::windows::Win32::Graphics::Dxgi::*;
use comum::windows::Win32::Graphics::Direct3D11::*;
use comum::windows::Win32::System::ProcessStatus::*;
use comum::windows::Win32::System::Threading::GetCurrentProcess;

unsafe fn mem(ad: &IDXGIAdapter3) -> String {
    let mut vi = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    let _ = ad.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut vi);
    let mut pm = PROCESS_MEMORY_COUNTERS_EX::default();
    let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut pm as *mut _ as *mut PROCESS_MEMORY_COUNTERS, std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32);
    format!("gpu={:.0}MB priv={:.0}MB", vi.CurrentUsage as f64 / 1048576.0, pm.PrivateUsage as f64 / 1048576.0)
}
fn main() -> Result<()> {
    let modo = std::env::args().nth(1).unwrap_or("camadas".into());
    let limite: Option<u64> = std::env::args().nth(2).and_then(|s| s.parse().ok());
    unsafe {
        let d3d = comum::gpu::criar_na_tela().ok_or(Error::from(E_FAIL))?;
        let dxgi: IDXGIDevice = d3d.cast()?;
        let ad: IDXGIAdapter3 = dxgi.GetAdapter()?.cast()?;
        let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dev = f.CreateDevice(&dxgi)?;
        println!("MaximumTextureMemory padrão = {} MB", dev.GetMaximumTextureMemory() / 1048576);
        if let Some(l) = limite {
            dev.SetMaximumTextureMemory(l * 1048576);
            println!("limite agora {} MB", dev.GetMaximumTextureMemory() / 1048576);
        }
        let dc = dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        println!("início: {}", mem(&ad));
        let props = |w: u32, h: u32| D2D1_BITMAP_PROPERTIES1 { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET, colorContext: std::mem::ManuallyDrop::new(None) };
        let fixo = dc.CreateBitmap(D2D_SIZE_U { width: 1200, height: 900 }, None, 0, &props(1200, 900))?;
        let br = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 0.5, b: 0.2, a: 1.0 }, None)?;
        for q in 0..600u32 {
            let alvo = if modo == "alvos" { dc.CreateBitmap(D2D_SIZE_U { width: 300 + (q * 7) % 1500, height: 200 + (q * 5) % 900 }, None, 0, &props(0, 0))? } else { fixo.clone() };
            dc.SetTarget(&alvo);
            dc.BeginDraw();
            dc.Clear(None);
            let w = 100.0 + (q % 300) as f32 * 3.0;
            let h = 40.0 + (q % 300) as f32 * 2.0;
            let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 10.0, top: 10.0, right: 10.0 + w, bottom: 10.0 + h }, radiusX: 20.0, radiusY: 20.0 };
            let g: ID2D1Geometry = if modo.starts_with("caminho") {
                let pg = f.CreatePathGeometry()?;
                let sk = pg.Open()?;
                sk.BeginFigure(D2D_POINT_2F { x: 10.0, y: 10.0 }, D2D1_FIGURE_BEGIN_FILLED);
                sk.AddBezier(&D2D1_BEZIER_SEGMENT { point1: D2D_POINT_2F { x: 10.0 + w, y: 0.0 }, point2: D2D_POINT_2F { x: 20.0 + w, y: h }, point3: D2D_POINT_2F { x: 10.0 + w, y: 10.0 + h } });
                sk.AddLine(D2D_POINT_2F { x: 10.0, y: 10.0 + h });
                sk.EndFigure(D2D1_FIGURE_END_CLOSED);
                sk.Close()?;
                pg.cast()?
            } else { f.CreateRoundedRectangleGeometry(&rr)?.cast()? };
            if modo == "efeitos" {
                let fx = dc.CreateEffect(&CLSID_D2D1GaussianBlur)?;
                let src = dc.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, None, 0, &props(0, 0))?;
                fx.SetInput(0, &src, true);
                dc.DrawImage(&fx.GetOutput()?, None, None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
            }
            let lp = D2D1_LAYER_PARAMETERS1 { contentBounds: D2D_RECT_F { left: -1e7, top: -1e7, right: 1e7, bottom: 1e7 }, geometricMask: std::mem::ManuallyDrop::new(Some(g.clone())), maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, maskTransform: comum::windows::Foundation::Numerics::Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 }, opacity: 0.8, opacityBrush: std::mem::ManuallyDrop::new(None), layerOptions: D2D1_LAYER_OPTIONS1_NONE };
            dc.PushLayer(&lp, None);
            if modo.ends_with("_ok") {
                drop(std::mem::ManuallyDrop::into_inner(lp.geometricMask));
            }
            dc.FillGeometry(&g, &br, None);
            dc.PopLayer();
            dc.EndDraw(None, None)?;
            dc.SetTarget(None);
            if q % 100 == 99 {
                println!("quadro {}: {}", q + 1, mem(&ad));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        println!("fim: {}", mem(&ad));
        d3d.GetImmediateContext()?.Flush();
        std::thread::sleep(std::time::Duration::from_millis(300));
        println!("depois do Flush: {}", mem(&ad));
        dev.ClearResources(0);
        std::thread::sleep(std::time::Duration::from_millis(300));
        println!("depois do ClearResources(0): {}", mem(&ad));
        let _ = dxgi.cast::<IDXGIDevice3>()?.Trim();
        std::thread::sleep(std::time::Duration::from_millis(300));
        println!("depois do Trim: {}", mem(&ad));
    }
    Ok(())
}
