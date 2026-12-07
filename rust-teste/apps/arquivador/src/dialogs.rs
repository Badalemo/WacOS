use super::*;

pub(super) fn center(owner: HWND, child: HWND) {
    unsafe {
        let (mut dlg, mut parent) = (RECT::default(), RECT::default());
        if GetWindowRect(child, &mut dlg).is_ok() && GetWindowRect(owner, &mut parent).is_ok() {
            let x = (parent.left + parent.right - dlg.right + dlg.left) / 2;
            let y = (parent.top + parent.bottom - dlg.bottom + dlg.top) / 2;
            let _ = SetWindowPos(
                child,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

pub(super) fn centered<T>(action: impl FnOnce() -> T) -> T {
    unsafe extern "system" fn find_owned(child: HWND, param: LPARAM) -> BOOL {
        let (owner, found) = &mut *(param.0 as *mut (HWND, HWND));
        if IsWindowVisible(child).as_bool() && GetWindow(child, GW_OWNER).ok() == Some(*owner) {
            let mut class = [0u16; 16];
            GetClassNameW(child, &mut class);
            if comum::from_w(&class) == "#32770" {
                *found = child;
                return FALSE;
            }
        }
        TRUE
    }
    let owner = ui::wnd().0 as usize;
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let owner = HWND(owner as *mut _);
            while !done.load(Ordering::Relaxed) {
                let mut windows = (owner, HWND::default());
                unsafe {
                    let _ = EnumWindows(Some(find_owned), LPARAM(&mut windows as *mut _ as isize));
                }
                if !windows.1 .0.is_null() {
                    // Explorer's picker can still apply its remembered position during activation.
                    std::thread::sleep(std::time::Duration::from_millis(70));
                    if !done.load(Ordering::Relaxed) && unsafe { IsWindow(windows.1).as_bool() } {
                        center(owner, windows.1);
                    }
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        });
        let result = action();
        done.store(true, Ordering::Relaxed);
        result
    })
}

pub(super) fn message_box(text: &str, title: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    centered(|| ui::message_box(text, title, style))
}
pub(super) fn alert(text: &str) {
    if !ui::modo_foto() {
        message_box(text, &tr(TITLE), MB_OK | MB_ICONERROR);
    }
}

pub(super) struct Password {
    request: Request,
    text: String,
    shown: bool,
    wrong: bool,
}

fn bounds(w: f32, h: f32) -> RectF {
    rf(
        (w - 410.0) * 0.5,
        (h - 192.0) * 0.5,
        (w + 410.0) * 0.5,
        (h + 192.0) * 0.5,
    )
}
fn input(b: RectF) -> RectF {
    rf(b.left + 20.0, b.top + 78.0, b.right - 106.0, b.top + 108.0)
}

pub(super) fn edit(r: RectF, text: &str, shown: bool, commit: impl FnMut(String, i32) + 'static) {
    ui::field_open(r, text, 13.0, false, commit);
    set_password_visibility(shown);
}

pub(super) fn set_password_visibility(shown: bool) -> bool {
    let h = ui::s().field.h;
    if h.0.is_null() {
        return false;
    }
    unsafe {
        let style = GetWindowLongW(h, GWL_STYLE);
        let style = if shown {
            style & !(ES_PASSWORD as i32)
        } else {
            style | ES_PASSWORD as i32
        };
        let _ = SetWindowLongW(h, GWL_STYLE, style);
        SendMessageW(
            h,
            0x00cc,
            WPARAM(if shown { 0 } else { '•' as usize }),
            LPARAM(0),
        );
        let _ = InvalidateRect(h, None, FALSE);
    }
    true
}

fn password_rect() -> RectF {
    let size = ui::size();
    let mut r = input(bounds(size.width, size.height));
    r.left += 8.0;
    r.right -= 6.0;
    r
}

pub(super) fn resize_password_field() {
    let h = ui::s().field.h;
    if h.0.is_null() {
        return;
    }
    let r = if s().name_dialog.is_some() {
        let size = ui::size();
        let b = bounds(size.width, size.height);
        rf(b.left + 28.0, b.top + 78.0, b.right - 28.0, b.top + 108.0)
    } else if s().dialog.is_some() {
        password_rect()
    } else if s().view == View::Create {
        views::create_password_rect(ui::size().width)
    } else {
        return;
    };
    let scale = ui::sc();
    let mut current = RECT::default();
    unsafe {
        if GetWindowRect(h, &mut current).is_ok() {
            let height = current.bottom - current.top;
            let x = (r.left * scale).round() as i32;
            let y = ((r.top + r.bottom) * 0.5 * scale).round() as i32 - height / 2;
            let width = ((r.right - r.left) * scale).round() as i32;
            let _ = SetWindowPos(h, None, x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}

pub(super) fn password(request: Request, wrong: bool) {
    ui::field_close();
    s().dialog = Some(Password {
        request,
        text: String::new(),
        shown: false,
        wrong,
    });
    s().hot = None;
    ui::invalidate();
    focus();
}
fn focus() {
    if ui::modo_foto() {
        return;
    }
    let r = password_rect();
    let Some(state) = s().dialog.as_ref() else {
        return;
    };
    let (text, shown) = (state.text.clone(), state.shown);
    edit(r, &text, shown, |value, code| {
        if let Some(dialog) = s().dialog.as_mut() {
            dialog.text = value;
        }
        match VIRTUAL_KEY(code as u16) {
            VK_RETURN => ui::post(ui::wnd(), WM_APP + 11, 1, 0),
            VK_ESCAPE => ui::post(ui::wnd(), WM_APP + 11, 0, 0),
            _ => (),
        }
        ui::invalidate();
    });
}

pub(super) fn choose(action: Action) {
    match action {
        Action::DialogCancel => {
            if let Some(job) = &s().job {
                job.cancel.store(true, Ordering::Relaxed);
            } else {
                ui::field_close();
                s().dialog = None;
                s().quick_extract = None;
                s().status.clear();
            }
        }
        Action::DialogOk if s().job.is_none() => {
            ui::field_close();
            if let Some(state) = s().dialog.as_ref() {
                let (request_, password) = (state.request.clone(), state.text.clone());
                if password.is_empty() {
                    focus();
                } else {
                    request(request_, password);
                }
            }
        }
        Action::DialogEdit if s().job.is_none() => focus(),
        Action::DialogReveal if s().job.is_none() => {
            if let Some(state) = s().dialog.as_mut() {
                state.shown = !state.shown;
                if !set_password_visibility(state.shown) {
                    focus();
                }
            }
        }
        _ => (),
    }
    ui::invalidate();
}

pub(super) fn draw(w: f32, h: f32) {
    let b = bounds(w, h);
    s().hits.clear();
    ui::fill(rf(0.0, 0.0, w, h), col(0.0, 0.0, 0.0, 0.34), 0.0);
    let background = if s().appearance.0 {
        rgb(43, 43, 47, 1.0)
    } else {
        rgb(252, 252, 254, 1.0)
    };
    ui::fill(b, background, 13.0);
    ui::stroke_rect(b, divider(), 13.0, 1.0);
    use comum::windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_SEMI_BOLD;
    ui::text(
        &tr("Senha do arquivo"),
        &ui::fmt_w(16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
        rf(b.left + 20.0, b.top + 11.0, b.right - 20.0, b.top + 40.0),
        ink(),
    );
    let dialog = s().dialog.as_ref().unwrap();
    let busy = s().job.is_some();
    let shown = dialog.shown;
    let text = if shown {
        dialog.text.clone()
    } else {
        "•".repeat(dialog.text.chars().count().min(64))
    };
    let (subtitle, color) = if busy {
        (tr("Verificando senha…"), subtle())
    } else if dialog.wrong {
        (tr("Senha incorreta"), rgb(224, 71, 68, 1.0))
    } else {
        (tr("Digite a senha do arquivo."), subtle())
    };
    label(
        &subtitle,
        rf(b.left + 20.0, b.top + 42.0, b.right - 20.0, b.top + 66.0),
        color,
    );
    let r = input(b);
    ui::fill(r, Cor { a: 0.065, ..ink() }, 6.0);
    ui::stroke_rect(r, divider(), 6.0, 1.0);
    label(
        &text,
        rf(r.left + 8.0, r.top, r.right - 6.0, r.bottom),
        ink(),
    );
    button(
        &tr(if shown { "Ocultar" } else { "Mostrar" }),
        rf(r.right + 8.0, r.top, b.right - 20.0, r.bottom),
        Action::DialogReveal,
        !busy,
    );
    if !busy {
        s().hits.push((r, Action::DialogEdit));
    }
    button(
        &tr("Cancelar"),
        rf(
            b.right - 222.0,
            b.bottom - 50.0,
            b.right - 123.0,
            b.bottom - 20.0,
        ),
        Action::DialogCancel,
        true,
    );
    views::primary(
        "OK",
        rf(
            b.right - 114.0,
            b.bottom - 50.0,
            b.right - 20.0,
            b.bottom - 20.0,
        ),
        Action::DialogOk,
        !busy,
    );
}

pub(super) struct Name {
    entry: Option<Entry>,
    value: String,
}
pub(super) fn name(entry: Option<Entry>) {
    let value = entry
        .as_ref()
        .map(|e| e.path.rsplit('/').next().unwrap_or(&e.path).to_owned())
        .unwrap_or_default();
    s().name_dialog = Some(Name { entry, value });
    focus_name();
    ui::invalidate();
}
fn focus_name() {
    let size = ui::size();
    let b = bounds(size.width, size.height);
    let Some(value) = s().name_dialog.as_ref().map(|state| state.value.clone()) else {
        return;
    };
    ui::field_open(
        rf(b.left + 28.0, b.top + 78.0, b.right - 28.0, b.top + 108.0),
        &value,
        13.0,
        false,
        |value, key| {
            if let Some(state) = s().name_dialog.as_mut() {
                state.value = value;
            }
            match VIRTUAL_KEY(key as u16) {
                VK_RETURN => ui::post(ui::wnd(), WM_APP + 13, 1, 0),
                VK_ESCAPE => ui::post(ui::wnd(), WM_APP + 13, 0, 0),
                _ => (),
            }
            ui::invalidate();
        },
    );
}

pub(super) fn choose_name(action: Action) {
    match action {
        Action::NameEdit => focus_name(),
        Action::NameCancel => {
            ui::field_close();
            s().name_dialog = None;
        }
        Action::NameOk => {
            ui::field_close();
            let Some(state) = s().name_dialog.take() else {
                return;
            };
            let value = state.value.trim();
            if value.is_empty()
                || value.contains(['/', '\\'])
                || archive::safe_name(value).is_err()
                || value == "."
            {
                s().name_dialog = Some(state);
                dialogs::alert(&tr("Nome inválido."));
                focus_name();
                return;
            }
            if let Some(entry) = state.entry {
                let to = entry.path.rsplit_once('/').map_or_else(
                    || value.to_owned(),
                    |(folder, _)| format!("{folder}/{value}"),
                );
                if entry.path != to {
                    edit_archive(operations::Edit::Rename(entry.path, to));
                }
            } else {
                edit_archive(operations::Edit::Folder(archive_path(value)));
            }
        }
        _ => (),
    }
    ui::invalidate();
}

pub(super) fn draw_name(w: f32, h: f32) {
    let b = bounds(w, h);
    s().hits.clear();
    ui::fill(rf(0.0, 0.0, w, h), col(0.0, 0.0, 0.0, 0.34), 0.0);
    let background = if s().appearance.0 {
        rgb(43, 43, 47, 1.0)
    } else {
        rgb(252, 252, 254, 1.0)
    };
    ui::fill(b, background, 13.0);
    ui::stroke_rect(b, divider(), 13.0, 1.0);
    let state = s().name_dialog.as_ref().unwrap();
    let title = tr(if state.entry.is_some() {
        "Renomear"
    } else {
        "Nova Pasta"
    });
    use comum::windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_SEMI_BOLD;
    ui::text(
        &title,
        &ui::fmt_w(16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
        rf(b.left + 20.0, b.top + 11.0, b.right - 20.0, b.top + 44.0),
        ink(),
    );
    label(
        &tr("Nome"),
        rf(b.left + 20.0, b.top + 46.0, b.right - 20.0, b.top + 72.0),
        subtle(),
    );
    let edit = rf(b.left + 20.0, b.top + 78.0, b.right - 20.0, b.top + 108.0);
    ui::fill(edit, Cor { a: 0.065, ..ink() }, 6.0);
    label(
        &state.value,
        rf(edit.left + 8.0, edit.top, edit.right - 6.0, edit.bottom),
        ink(),
    );
    s().hits.push((edit, Action::NameEdit));
    button(
        &tr("Cancelar"),
        rf(
            b.right - 222.0,
            b.bottom - 50.0,
            b.right - 123.0,
            b.bottom - 20.0,
        ),
        Action::NameCancel,
        true,
    );
    views::primary(
        "OK",
        rf(
            b.right - 114.0,
            b.bottom - 50.0,
            b.right - 20.0,
            b.bottom - 20.0,
        ),
        Action::NameOk,
        true,
    );
}
