use super::*;
use comum::windows::core::Interface;
use comum::windows::Win32::{
    Graphics::Direct2D::{ID2D1Bitmap, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR},
    Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
};
use std::collections::HashMap;

#[derive(Default)]
struct Icons {
    target: usize,
    handles: HashMap<String, Option<HICON>>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
}
thread_local! { static ICONS: std::cell::RefCell<Icons> = Default::default(); }

pub(super) fn file(name: &str, x: f32, y: f32) -> bool {
    file_scaled(name, x, y, 16.0)
}
pub(super) fn file_scaled(name: &str, x: f32, y: f32, size: f32) -> bool {
    let ext = Path::new(name)
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let cache_key = format!("{size}:{ext}");
    ICONS.with(|icons| {
        let mut icons = icons.borrow_mut();
        let target = ui::rt().as_raw() as usize;
        if icons.target != target {
            icons.bitmaps.clear();
            icons.target = target;
        }
        let icon = *icons
            .handles
            .entry(cache_key.clone())
            .or_insert_with(|| unsafe {
                let name = wz(&format!("item.{ext}"));
                let mut item = SHFILEINFOW::default();
                let found = SHGetFileInfoW(
                    pc(&name),
                    FILE_ATTRIBUTE_NORMAL,
                    Some(&mut item),
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_USEFILEATTRIBUTES
                        | SHGFI_ICON
                        | if size <= 16.0 {
                            SHGFI_SMALLICON
                        } else {
                            SHGFI_LARGEICON
                        },
                );
                (found != 0 && !item.hIcon.0.is_null()).then_some(item.hIcon)
            });
        let bitmap = icons
            .bitmaps
            .entry(cache_key)
            .or_insert_with(|| icon.and_then(ui::icon_to_bitmap));
        if let Some(bitmap) = bitmap {
            unsafe {
                ui::rt().DrawBitmap(
                    &*bitmap,
                    Some(&rf(x, y - size / 2.0, x + size, y + size / 2.0)),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            true
        } else {
            false
        }
    })
}

pub(super) fn reset() {
    ICONS.with(|icons| {
        icons.borrow_mut().bitmaps.clear();
    });
}

impl Drop for Icons {
    fn drop(&mut self) {
        for h in self.handles.values().flatten() {
            unsafe {
                let _ = DestroyIcon(*h);
            }
        }
    }
}
