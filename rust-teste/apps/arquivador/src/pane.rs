use super::*;
use comum::windows::{
    core::Interface,
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        Imaging::*,
    },
};
use std::collections::VecDeque;

const TEXT_LIMIT: u64 = 256 * 1024;
const IMAGE_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Pane {
    pub enabled: bool,
    pub scroll: usize,
    key: Option<String>,
    cache: VecDeque<(String, Content)>,
    task: Option<Task>,
    bitmap: Option<(usize, ID2D1Bitmap)>,
}

struct Task {
    key: String,
    cancel: Arc<AtomicBool>,
    recv: mpsc::Receiver<Content>,
}
enum Content {
    Text(Vec<String>),
    Image(u32, u32, Vec<u8>),
    Metadata,
    Locked,
    Unavailable,
}

fn content(path: &Path, item: &Entry, pass: &str, cancel: &AtomicBool) -> Content {
    let ext = Path::new(&item.path)
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let image = matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "ico"
    );
    let text = matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "json"
            | "toml"
            | "rs"
            | "ini"
            | "cfg"
            | "log"
            | "xml"
            | "yaml"
            | "yml"
            | "csv"
            | "tsv"
            | "html"
            | "css"
            | "js"
            | "ts"
            | "py"
            | "java"
            | "c"
            | "h"
            | "cpp"
            | "sh"
            | "ps1"
            | "sql"
            | "rb"
            | "go"
    );
    if !image && !text {
        return Content::Metadata;
    }
    let limit = if image { IMAGE_LIMIT } else { TEXT_LIMIT };
    if item.size.is_some_and(|size| size > limit) {
        return Content::Metadata;
    }
    match operations::read_preview(path, item, pass, limit + 1, cancel) {
        Ok(bytes) if bytes.len() as u64 <= limit => {
            if image {
                return decode(&bytes).unwrap_or(Content::Unavailable);
            }
            let source = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
                let little = bytes[0] == 0xff;
                String::from_utf16_lossy(
                    &bytes[2..]
                        .chunks_exact(2)
                        .map(|pair| {
                            if little {
                                u16::from_le_bytes([pair[0], pair[1]])
                            } else {
                                u16::from_be_bytes([pair[0], pair[1]])
                            }
                        })
                        .collect::<Vec<_>>(),
                )
            } else {
                String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
                    .into_owned()
            };
            Content::Text(
                source
                    .lines()
                    .take(16384)
                    .map(|s| s.chars().take(512).collect())
                    .collect(),
            )
        }
        Ok(_) => Content::Metadata,
        Err(error) if archive::password_error(error.as_ref()) => Content::Locked,
        Err(_) => Content::Unavailable,
    }
}

fn decode(bytes: &[u8]) -> Option<Content> {
    unsafe fn frame(bytes: &[u8]) -> comum::windows::core::Result<Content> {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let source = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        source.GetSize(&mut w, &mut h)?;
        if w == 0 || h == 0 || w as u64 * h as u64 > 20_000_000 {
            return Ok(Content::Metadata);
        }
        let max = w.max(h);
        let (w, h) = if max > 1200 {
            (w * 1200 / max, h * 1200 / max)
        } else {
            (w, h)
        };
        let (w, h) = (w.max(1), h.max(1));
        let scaled = wic.CreateBitmapScaler()?;
        scaled.Initialize(&source, w, h, WICBitmapInterpolationModeFant)?;
        let cv = wic.CreateFormatConverter()?;
        cv.Initialize(
            &scaled,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        cv.CopyPixels(std::ptr::null(), w * 4, &mut pixels)?;
        Ok(Content::Image(w, h, pixels))
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let result = frame(bytes).ok();
        CoUninitialize();
        result
    }
}

pub(super) fn reset() {
    let pane = &mut s().pane;
    if let Some(task) = &pane.task {
        task.cancel.store(true, Ordering::Relaxed);
    }
    pane.cache.clear();
    pane.key = None;
    pane.bitmap = None;
}

pub(super) fn update() {
    let state = s();
    let selected = state
        .selected
        .iter()
        .next()
        .and_then(|idx| state.rows.get(*idx))
        .filter(|e| !e.directory);
    let next = if state.pane.enabled && state.view == View::Browser {
        selected.map(|e| e.path.clone())
    } else {
        None
    };
    if state.pane.key != next {
        state.pane.key = next;
        state.pane.scroll = 0;
        state.pane.bitmap = None;
        if let Some(task) = &state.pane.task {
            task.cancel.store(true, Ordering::Relaxed);
        }
    }
    let Some(key) = state.pane.key.as_ref() else {
        return;
    };
    if state.pane.task.is_some() || state.pane.cache.iter().any(|(name, _)| name == key) {
        return;
    }
    let (Some(entry), Some(path)) = (selected.cloned(), state.path.clone()) else {
        return;
    };
    if entry.encrypted && state.extract_password.is_empty() {
        state.pane.cache.push_front((key.clone(), Content::Locked));
        return;
    }
    let (send, recv) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let task_cancel = cancel.clone();
    let password = state.extract_password.clone();
    let hwnd = ui::wnd().0 as usize;
    state.pane.task = Some(Task {
        key: key.clone(),
        cancel,
        recv,
    });
    std::thread::spawn(move || {
        let result = content(&path, &entry, &password, &task_cancel);
        let _ = send.send(result);
        ui::post(HWND(hwnd as *mut _), WM_APP + 12, 0, 0);
    });
}

pub(super) fn finished() {
    let pane = &mut s().pane;
    if let Some(task) = pane.task.take() {
        if let Ok(value) = task.recv.try_recv() {
            if !task.cancel.load(Ordering::Relaxed) {
                pane.cache.push_front((task.key, value));
                pane.cache.truncate(5);
            }
        }
    }
    update();
    ui::invalidate();
}

pub(super) fn list_width(w: f32) -> f32 {
    if s().view == View::Browser && s().pane.enabled {
        w - (w * 0.34).clamp(245.0, 378.0)
    } else {
        w
    }
}

pub(super) fn draw(x: f32, w: f32, y: f32, bottom: f32) {
    ui::fill(rf(x, y, w, bottom), Cor { a: 0.034, ..ink() }, 0.0);
    ui::line(comum::pt(x, y), comum::pt(x, bottom), divider(), 1.0);
    let state = s();
    let Some(entry) = state
        .selected
        .iter()
        .next()
        .and_then(|i| state.rows.get(*i))
        .cloned()
    else {
        label(
            &tr("Selecione um arquivo para visualizar."),
            rf(x + 14.0, y + 7.0, w - 12.0, y + 34.0),
            subtle(),
        );
        return;
    };
    let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
    ui::text(
        name,
        &ui::fmt_w(14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
        rf(x + 14.0, y + 8.0, w - 13.0, y + 38.0),
        ink(),
    );
    let size = |n: Option<u64>| n.map(views::format_size).unwrap_or_else(|| "—".into());
    let ratio = match (entry.size, entry.packed) {
        (Some(size), Some(packed)) if size > 0 => {
            format!("{:.0}%", 100.0 - packed as f64 * 100.0 / size as f64)
        }
        _ => "—".into(),
    };
    let meta = [
        ("Tamanho", size(entry.size)),
        ("Compactado", size(entry.packed)),
        ("Taxa", ratio),
        (
            "Modificado",
            if entry.modified.is_empty() {
                "—".into()
            } else {
                entry.modified
            },
        ),
        (
            "Criptografia",
            tr(if entry.encrypted {
                "Criptografado"
            } else {
                "Sem criptografia"
            }),
        ),
    ];
    for (i, (key, value)) in meta.iter().enumerate() {
        let top = y + 42.0 + i as f32 * 21.0;
        label(&tr(key), rf(x + 14.0, top, x + 111.0, top + 21.0), subtle());
        label(value, rf(x + 116.0, top, w - 13.0, top + 21.0), ink());
    }
    let start = y + 157.0;
    let rect = rf(x + 14.0, start, w - 14.0, bottom - 12.0);
    if rect.bottom <= rect.top {
        return;
    }
    let pane = &mut state.pane;
    let data = pane
        .key
        .as_ref()
        .and_then(|key| pane.cache.iter().find(|(name, _)| name == key))
        .map(|(_, item)| item);
    match data {
        Some(Content::Text(lines)) => {
            let visible = ((rect.bottom - rect.top) / 19.0).floor() as usize;
            pane.scroll = pane.scroll.min(lines.len().saturating_sub(visible.max(1)));
            ui::push_clip(rect);
            let font = ui::fmt_full(
                12.0,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
                Some("Consolas"),
            );
            for (i, line) in lines.iter().skip(pane.scroll).take(visible).enumerate() {
                let y = rect.top + i as f32 * 19.0;
                ui::text(line, &font, rf(rect.left, y, rect.right, y + 19.0), ink());
            }
            ui::pop_clip();
        }
        Some(Content::Image(width, height, bytes)) => {
            let target = ui::rt().as_raw() as usize;
            if pane.bitmap.as_ref().is_none_or(|(id, _)| *id != target) {
                let props = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                pane.bitmap = unsafe {
                    ui::rt()
                        .CreateBitmap(
                            D2D_SIZE_U {
                                width: *width,
                                height: *height,
                            },
                            Some(bytes.as_ptr().cast()),
                            width * 4,
                            &props,
                        )
                        .ok()
                        .map(|bitmap| (target, bitmap))
                };
            }
            if let Some((_, bitmap)) = &pane.bitmap {
                let world = (rect.right - rect.left) / *width as f32;
                let scale = world
                    .min((rect.bottom - rect.top) / *height as f32)
                    .min(1.0);
                let x = (rect.left + rect.right - *width as f32 * scale) * 0.5;
                unsafe {
                    ui::rt().DrawBitmap(
                        bitmap,
                        Some(&rf(
                            x,
                            rect.top,
                            x + *width as f32 * scale,
                            rect.top + *height as f32 * scale,
                        )),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                }
            }
        }
        Some(Content::Metadata) => {
            if !art::file_scaled(name, (x + w - 56.0) * 0.5, start + 30.0, 56.0) {
                label(name, rect, subtle());
            }
        }
        Some(Content::Locked) => label(&tr("Digite a senha do arquivo."), rect, subtle()),
        Some(Content::Unavailable) => label(&tr("Visualização indisponível."), rect, subtle()),
        None => {
            if !entry.directory {
                label(&tr("Lendo arquivo…"), rect, subtle());
            }
        }
    }
}
