use super::super::emit;
use crate::api::tray::{TrayItem, TrayItemKind, TraySignalKind};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST, MonitorFromPoint, ReleaseDC,
    SelectObject,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    GdipAddPathArc, GdipAddPathLine, GdipClosePathFigure, GdipCreateBitmapFromScan0,
    GdipCreateFont, GdipCreateFontFamilyFromName, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeleteStringFormat, GdipDisposeImage, GdipDrawArc, GdipDrawEllipse, GdipDrawLine,
    GdipDrawPath, GdipDrawString, GdipFillEllipse, GdipFillPath, GdipFlush,
    GdipGetImageGraphicsContext, GdipGraphicsClear, GdipSetSmoothingMode,
    GdipSetStringFormatAlign, GdipSetStringFormatLineAlign, GdipSetTextRenderingHint,
    GdiplusStartup, GdiplusStartupInput, GdiplusStartupOutput, GpBitmap, GpBrush, GpFont,
    GpFontFamily, GpGraphics, GpPath, GpStringFormat,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, IsWindow, PostMessageW, RegisterClassW, SetForegroundWindow,
    ShowWindow, TranslateMessage, UpdateLayeredWindow, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SW_SHOW, ULW_ALPHA, WM_ACTIVATE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const CLASS_NAME: &str = "FlClashTrayMenu";
const ICON_ID: u32 = 1;
const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E200B;
const BACKGROUND_WIDTH: f32 = 268.0;
const SHADOW_SIZE: f32 = 14.0;
const HEADER_TOP: f32 = 4.0;
const HEADER_HEIGHT: f32 = 40.0;
const ROW_HEIGHT: f32 = 34.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const CARD_BOTTOM: f32 = 6.0;
const CARD_RADIUS: f32 = 14.0;

static POPUP_HWND: AtomicIsize = AtomicIsize::new(0);
static MENU_BUSY: AtomicBool = AtomicBool::new(false);
static POPUP: Mutex<Option<Popup>> = Mutex::new(None);
static GDI_PLUS: OnceLock<bool> = OnceLock::new();

struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        MENU_BUSY.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy)]
struct MenuRow {
    item: usize,
    top: i32,
    height: i32,
}

struct MenuLayout {
    shadow: i32,
    card_width: i32,
    card_height: i32,
    width: i32,
    height: i32,
    rows: Vec<MenuRow>,
}

struct Popup {
    items: Vec<TrayItem>,
    layout: MenuLayout,
    scale: f32,
    dark: bool,
    hover: Option<usize>,
    activated: bool,
    selected: Option<u32>,
    x: i32,
    y: i32,
}

struct Surface {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Palette {
    background: u32,
    border: u32,
    text: u32,
    muted: u32,
    hover: u32,
    accent: u32,
    on_accent: u32,
    track: u32,
    separator: u32,
}

struct Fonts {
    family: *mut GpFontFamily,
    label: *mut GpFont,
    detail: *mut GpFont,
    brand: *mut GpFont,
}

pub(super) fn register_class() {
    unsafe {
        let instance = GetModuleHandleW(null());
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class_name().as_ptr(),
            ..zeroed()
        };
        RegisterClassW(&window_class);
    }
}

pub(super) fn open(owner: usize, items: Vec<TrayItem>) -> bool {
    if MENU_BUSY.swap(true, Ordering::SeqCst) {
        let existing = POPUP_HWND.load(Ordering::SeqCst);
        if existing != 0 {
            unsafe { PostMessageW(existing as HWND, WM_CLOSE, 0, 0) };
        }
        return true;
    }
    let spawned = std::thread::Builder::new()
        .name("tray-menu".into())
        .spawn(move || run(owner, items))
        .is_ok();
    if !spawned {
        MENU_BUSY.store(false, Ordering::SeqCst);
    }
    spawned
}

fn run(owner: usize, items: Vec<TrayItem>) {
    let _busy = BusyGuard;
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    unsafe {
        let owner = owner as HWND;
        let dpi = GetDpiForWindow(owner);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let Some(layout) = MenuLayout::new(&items, scale) else {
            return;
        };
        let (window_width, window_height) = (layout.width, layout.height);
        let Some((card_x, card_y)) = position(owner, layout.card_width, layout.card_height, scale)
        else {
            return;
        };
        let x = card_x - layout.shadow;
        let y = card_y - layout.shadow;
        *lock() = Some(Popup {
            items,
            layout,
            scale,
            dark: dark_mode(),
            hover: None,
            activated: false,
            selected: None,
            x,
            y,
        });
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name().as_ptr(),
            null(),
            WS_POPUP,
            x,
            y,
            window_width,
            window_height,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            *lock() = None;
            return;
        }
        POPUP_HWND.store(hwnd as isize, Ordering::SeqCst);
        if !refresh(hwnd) {
            *lock() = None;
            POPUP_HWND.store(0, Ordering::SeqCst);
            DestroyWindow(hwnd);
            return;
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let selected = lock().take().and_then(|popup| popup.selected);
        POPUP_HWND.store(0, Ordering::SeqCst);
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        if let Some(id) = selected {
            emit(TraySignalKind::ItemSelected, id);
        }
    }
}

fn lock() -> MutexGuard<'static, Option<Popup>> {
    POPUP.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn class_name() -> &'static [u16] {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| wide(CLASS_NAME)).as_slice()
}

impl MenuLayout {
    fn new(items: &[TrayItem], scale: f32) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let shadow = (SHADOW_SIZE * scale).round() as i32;
        let card_width = (BACKGROUND_WIDTH * scale).round() as i32;
        let header_top = (HEADER_TOP * scale).round() as i32;
        let header_height = (HEADER_HEIGHT * scale).round() as i32;
        let row_height = (ROW_HEIGHT * scale).round() as i32;
        let separator_height = (SEPARATOR_HEIGHT * scale).round() as i32;
        let card_bottom = (CARD_BOTTOM * scale).round() as i32;
        let mut y = header_top + header_height;
        let mut rows = Vec::with_capacity(items.len());
        for (item, entry) in items.iter().enumerate() {
            let height = if entry.kind == TrayItemKind::Separator {
                separator_height
            } else {
                row_height
            };
            rows.push(MenuRow {
                item,
                top: y,
                height,
            });
            y += height;
        }
        let card_height = y + card_bottom;
        Some(Self {
            shadow,
            card_width,
            card_height,
            width: card_width + shadow * 2,
            height: card_height + shadow * 2,
            rows,
        })
    }

    fn row_at(&self, items: &[TrayItem], x: i32, y: i32) -> Option<usize> {
        let card_x = x - self.shadow;
        let card_y = y - self.shadow;
        if card_x < 0 || card_y < 0 || card_x >= self.card_width || card_y >= self.card_height {
            return None;
        }
        for row in &self.rows {
            if card_y >= row.top && card_y < row.top + row.height {
                let item = items.get(row.item)?;
                return is_clickable(item).then_some(row.item);
            }
        }
        None
    }

    fn next_clickable(&self, items: &[TrayItem], current: Option<usize>, delta: isize) -> Option<usize> {
        let clickable: Vec<usize> = self
            .rows
            .iter()
            .filter_map(|row| {
                items
                    .get(row.item)
                    .filter(|item| is_clickable(item))
                    .map(|_| row.item)
            })
            .collect();
        if clickable.is_empty() {
            return None;
        }
        let position = current
            .and_then(|value| clickable.iter().position(|item| *item == value))
            .unwrap_or(if delta > 0 { clickable.len() - 1 } else { 0 }) as isize;
        let next = (position + delta).rem_euclid(clickable.len() as isize) as usize;
        clickable.get(next).copied()
    }
}

fn is_clickable(item: &TrayItem) -> bool {
    item.enabled
        && !matches!(
            item.kind,
            TrayItemKind::Separator | TrayItemKind::Submenu
        )
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            background: 0xFF211C26,
            border: 0x26FFFFFF,
            text: 0xFFF3EDF7,
            muted: 0xFFBBB2C2,
            hover: 0x26D596E8,
            accent: 0xFFD596E8,
            on_accent: 0xFF2A1631,
            track: 0x66BBB2C2,
            separator: 0x24FFFFFF,
        }
    } else {
        Palette {
            background: 0xFFFCF8FE,
            border: 0x1F2A1F33,
            text: 0xFF1D1B20,
            muted: 0xFF6F6779,
            hover: 0x159A3FB0,
            accent: 0xFF9A3FB0,
            on_accent: 0xFFFFFFFF,
            track: 0x556F6779,
            separator: 0x1F2A1F33,
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_MOUSEMOVE => {
            let (x, y) = point_of(lparam);
            update_hover(hwnd, x, y);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = point_of(lparam);
            click_at(hwnd, x, y);
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            let close = {
                let mut guard = lock();
                match guard.as_mut() {
                    Some(popup) if active => {
                        popup.activated = true;
                        false
                    }
                    Some(popup) if popup.activated => true,
                    _ => false,
                }
            };
            if close {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            handle_key(hwnd, wparam as u16);
            0
        }
        WM_RBUTTONUP | WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            0
        }
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn point_of(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn update_hover(hwnd: HWND, x: i32, y: i32) {
    let changed = {
        let mut guard = lock();
        let Some(popup) = guard.as_mut() else {
            return;
        };
        let hover = popup.layout.row_at(&popup.items, x, y);
        if popup.hover == hover {
            return;
        }
        popup.hover = hover;
        true
    };
    if changed {
        let _ = refresh(hwnd);
    }
}

fn click_at(hwnd: HWND, x: i32, y: i32) {
    let selected = {
        let mut guard = lock();
        let Some(popup) = guard.as_mut() else {
            return;
        };
        let Some(index) = popup.layout.row_at(&popup.items, x, y) else {
            return;
        };
        let Some(item) = popup.items.get(index) else {
            return;
        };
        popup.selected = Some(item.id);
        true
    };
    if selected && unsafe { IsWindow(hwnd) } != 0 {
        unsafe { DestroyWindow(hwnd) };
    }
}

fn handle_key(hwnd: HWND, key: u16) {
    let mut refresh_needed = false;
    let mut close = false;
    {
        let mut guard = lock();
        let Some(popup) = guard.as_mut() else {
            return;
        };
        match key {
            VK_ESCAPE => close = true,
            VK_UP | VK_DOWN => {
                let delta = if key == VK_DOWN { 1 } else { -1 };
                let next = popup
                    .layout
                    .next_clickable(&popup.items, popup.hover, delta);
                if popup.hover != next {
                    popup.hover = next;
                    refresh_needed = true;
                }
            }
            VK_RETURN => {
                if let Some(index) = popup.hover {
                    if popup.items.get(index).is_some_and(is_clickable) {
                        popup.selected = Some(popup.items[index].id);
                        close = true;
                    }
                }
            }
            _ => {}
        }
    }
    if refresh_needed {
        let _ = refresh(hwnd);
    }
    if close && unsafe { IsWindow(hwnd) } != 0 {
        unsafe { DestroyWindow(hwnd) };
    }
}

fn refresh(hwnd: HWND) -> bool {
    let (surface, x, y) = {
        let guard = lock();
        let Some(popup) = guard.as_ref() else {
            return false;
        };
        let Some(surface) = render(popup) else {
            return false;
        };
        (surface, popup.x, popup.y)
    };
    present(hwnd, &surface, x, y)
}

fn gdi_plus_ready() -> bool {
    *GDI_PLUS.get_or_init(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut output: GdiplusStartupOutput = zeroed();
        let mut token = 0usize;
        GdiplusStartup(&mut token, &input, &mut output) == 0
    })
}

fn render(popup: &Popup) -> Option<Surface> {
    if !gdi_plus_ready() {
        return None;
    }
    let layout = &popup.layout;
    let width = layout.width;
    let height = layout.height;
    if width <= 0 || height <= 0 {
        return None;
    }
    let pixels = vec![0u8; width as usize * height as usize * 4];
    unsafe {
        let mut bitmap: *mut GpBitmap = null_mut();
        if GdipCreateBitmapFromScan0(
            width,
            height,
            width * 4,
            PIXEL_FORMAT_32BPP_PARGB,
            pixels.as_ptr(),
            &mut bitmap,
        ) != 0
        {
            return None;
        }
        let mut graphics: *mut GpGraphics = null_mut();
        if GdipGetImageGraphicsContext(bitmap.cast(), &mut graphics) != 0 {
            GdipDisposeImage(bitmap.cast());
            return None;
        }
        GdipSetSmoothingMode(graphics, 4);
        GdipSetTextRenderingHint(graphics, 3);
        GdipGraphicsClear(graphics, 0);
        draw(graphics, popup);
        GdipFlush(graphics, 1);
        GdipDeleteGraphics(graphics);
        GdipDisposeImage(bitmap.cast());
    }
    Some(Surface {
        width,
        height,
        pixels,
    })
}

unsafe fn draw(graphics: *mut GpGraphics, popup: &Popup) {
    let layout = &popup.layout;
    let scale = popup.scale;
    let colors = palette(popup.dark);
    let card_x = layout.shadow as f32;
    let card_y = layout.shadow as f32;
    let card_width = layout.card_width as f32;
    let card_height = layout.card_height as f32;
    let radius = CARD_RADIUS * scale;

    for (grow, alpha, offset) in [(6.0, 10u32, 5.0), (4.0, 16, 4.0), (2.0, 22, 3.0), (0.0, 28, 2.0)] {
        fill_round(
            graphics,
            card_x - grow * scale,
            card_y - grow * scale + offset * scale,
            card_width + grow * 2.0 * scale,
            card_height + grow * 2.0 * scale,
            radius + grow * scale,
            alpha << 24,
        );
    }
    fill_round(graphics, card_x, card_y, card_width, card_height, radius, colors.background);
    stroke_round(
        graphics,
        card_x + 0.5,
        card_y + 0.5,
        card_width - 1.0,
        card_height - 1.0,
        radius,
        scale,
        colors.border,
    );

    let header_top = card_y + HEADER_TOP * scale;
    let header_height = HEADER_HEIGHT * scale;
    let icon_size = 26.0 * scale;
    let icon_x = card_x + 14.0 * scale;
    let icon_y = header_top + (header_height - icon_size) / 2.0;
    fill_round(graphics, icon_x, icon_y, icon_size, icon_size, 8.0 * scale, colors.accent);
    draw_power(
        graphics,
        icon_x + icon_size / 2.0,
        icon_y + icon_size / 2.0,
        icon_size,
        colors.on_accent,
    );
    let divider_y = header_top + header_height;
    draw_line(
        graphics,
        card_x + 14.0 * scale,
        divider_y,
        card_x + card_width - 14.0 * scale,
        divider_y,
        scale,
        colors.separator,
    );

    let fonts = Fonts::create(scale);
    let near = make_format(0);
    let far = make_format(2);
    if let (Some(fonts), Some(near), Some(far)) = (fonts.as_ref(), near, far) {
        draw_text(
            graphics,
            "FlClash",
            fonts.brand,
            near,
            RectF::new(
                icon_x + icon_size + 10.0 * scale,
                header_top,
                card_width - icon_size - 38.0 * scale,
                header_height,
            ),
            colors.text,
        );
        for row in &layout.rows {
            let Some(item) = popup.items.get(row.item) else {
                continue;
            };
            let row_y = card_y + row.top as f32;
            let row_height = row.height as f32;
            if item.kind == TrayItemKind::Separator {
                draw_line(
                    graphics,
                    card_x + 14.0 * scale,
                    row_y + row_height / 2.0,
                    card_x + card_width - 14.0 * scale,
                    row_y + row_height / 2.0,
                    scale,
                    colors.separator,
                );
                continue;
            }
            let enabled = item.enabled;
            let hovered = enabled && popup.hover == Some(row.item);
            if hovered {
                fill_round(
                    graphics,
                    card_x + 6.0 * scale,
                    row_y + 1.0 * scale,
                    card_width - 12.0 * scale,
                    row_height - 2.0 * scale,
                    9.0 * scale,
                    colors.hover,
                );
            }
            let label_color = if enabled {
                colors.text
            } else {
                with_alpha(colors.text, 0x66)
            };
            let detail_color = if enabled {
                colors.muted
            } else {
                with_alpha(colors.muted, 0x66)
            };
            let checkbox = item.kind == TrayItemKind::Checkbox;
            let check_slot = if checkbox { 24.0 * scale } else { 0.0 };
            let right_edge = card_x + card_width - 14.0 * scale;
            let detail_right = right_edge - check_slot;
            let detail = item.detail.as_deref().filter(|value| !value.is_empty());
            if let Some(detail) = detail {
                let detail_width = 84.0 * scale;
                draw_text(
                    graphics,
                    detail,
                    fonts.detail,
                    far,
                    RectF::new(
                        detail_right - detail_width,
                        row_y,
                        detail_width,
                        row_height,
                    ),
                    detail_color,
                );
            }
            let label_left = card_x + 16.0 * scale;
            let label_right = detail_right
                - if detail.is_some() {
                    90.0 * scale
                } else {
                    0.0
                };
            let label_width = (label_right - label_left).max(0.0);
            if label_width > 0.0 {
                draw_text(
                    graphics,
                    &item.label,
                    fonts.label,
                    near,
                    RectF::new(label_left, row_y, label_width, row_height),
                    label_color,
                );
            }
            if checkbox {
                let center_x = detail_right + 12.0 * scale;
                let center_y = row_y + row_height / 2.0;
                let radius = 7.0 * scale;
                if item.checked {
                    fill_circle(graphics, center_x, center_y, radius, colors.accent);
                    let check_color = if enabled {
                        colors.on_accent
                    } else {
                        with_alpha(colors.on_accent, 0x66)
                    };
                    draw_line(
                        graphics,
                        center_x - 3.2 * scale,
                        center_y,
                        center_x - 0.8 * scale,
                        center_y + 2.3 * scale,
                        1.8 * scale,
                        check_color,
                    );
                    draw_line(
                        graphics,
                        center_x - 0.8 * scale,
                        center_y + 2.3 * scale,
                        center_x + 3.3 * scale,
                        center_y - 2.4 * scale,
                        1.8 * scale,
                        check_color,
                    );
                } else {
                    stroke_circle(
                        graphics,
                        center_x,
                        center_y,
                        radius,
                        1.3 * scale,
                        if enabled {
                            colors.track
                        } else {
                            with_alpha(colors.track, 0x44)
                        },
                    );
                }
            }
        }
    }
    if let Some(fonts) = fonts {
        fonts.delete();
    }
    if let Some(format) = near {
        GdipDeleteStringFormat(format);
    }
    if let Some(format) = far {
        GdipDeleteStringFormat(format);
    }
}

fn with_alpha(color: u32, alpha: u8) -> u32 {
    (color & 0x00FFFFFF) | ((alpha as u32) << 24)
}

#[derive(Clone, Copy)]
struct RectF {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl RectF {
    fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn into_gdi(self) -> windows_sys::Win32::Graphics::GdiPlus::RectF {
        windows_sys::Win32::Graphics::GdiPlus::RectF {
            X: self.x,
            Y: self.y,
            Width: self.width,
            Height: self.height,
        }
    }
}

impl Fonts {
    unsafe fn create(scale: f32) -> Option<Self> {
        let mut family: *mut GpFontFamily = null_mut();
        for name in ["Microsoft YaHei UI", "Segoe UI", "Arial"] {
            let name = wide(name);
            if GdipCreateFontFamilyFromName(name.as_ptr(), null_mut(), &mut family) == 0 {
                break;
            }
            family = null_mut();
        }
        if family.is_null() {
            return None;
        }
        let mut label: *mut GpFont = null_mut();
        let mut detail: *mut GpFont = null_mut();
        let mut brand: *mut GpFont = null_mut();
        GdipCreateFont(family, 13.0 * scale, 0, 2, &mut label);
        GdipCreateFont(family, 11.5 * scale, 0, 2, &mut detail);
        GdipCreateFont(family, 14.0 * scale, 1, 2, &mut brand);
        if label.is_null() || detail.is_null() || brand.is_null() {
            if !label.is_null() {
                GdipDeleteFont(label);
            }
            if !detail.is_null() {
                GdipDeleteFont(detail);
            }
            if !brand.is_null() {
                GdipDeleteFont(brand);
            }
            GdipDeleteFontFamily(family);
            return None;
        }
        Some(Self {
            family,
            label,
            detail,
            brand,
        })
    }

    unsafe fn delete(self) {
        GdipDeleteFont(self.label);
        GdipDeleteFont(self.detail);
        GdipDeleteFont(self.brand);
        GdipDeleteFontFamily(self.family);
    }
}

unsafe fn make_format(alignment: i32) -> Option<*mut GpStringFormat> {
    let mut format: *mut GpStringFormat = null_mut();
    if GdipCreateStringFormat(0x1000, 0, &mut format) != 0 {
        return None;
    }
    GdipSetStringFormatAlign(format, alignment);
    GdipSetStringFormatLineAlign(format, 1);
    Some(format)
}

unsafe fn draw_text(
    graphics: *mut GpGraphics,
    text: &str,
    font: *mut GpFont,
    format: *mut GpStringFormat,
    rect: RectF,
    color: u32,
) {
    let mut brush = null_mut();
    if GdipCreateSolidFill(color, &mut brush) != 0 {
        return;
    }
    let text = wide(text);
    let rect = rect.into_gdi();
    GdipDrawString(
        graphics,
        text.as_ptr(),
        text.len() as i32 - 1,
        font,
        &rect,
        format,
        brush as *const GpBrush,
    );
    GdipDeleteBrush(brush.cast());
}

unsafe fn round_path(x: f32, y: f32, width: f32, height: f32, radius: f32) -> *mut GpPath {
    let mut path: *mut GpPath = null_mut();
    if GdipCreatePath(1, &mut path) != 0 {
        return null_mut();
    }
    let radius = radius.min(width / 2.0).min(height / 2.0);
    if radius <= 0.0 {
        GdipAddPathLine(path, x, y, x + width, y);
        GdipAddPathLine(path, x + width, y, x + width, y + height);
        GdipAddPathLine(path, x + width, y + height, x, y + height);
        GdipAddPathLine(path, x, y + height, x, y);
    } else {
        let size = radius * 2.0;
        GdipAddPathArc(path, x, y, size, size, 180.0, 90.0);
        GdipAddPathArc(path, x + width - size, y, size, size, 270.0, 90.0);
        GdipAddPathArc(path, x + width - size, y + height - size, size, size, 0.0, 90.0);
        GdipAddPathArc(path, x, y + height - size, size, size, 90.0, 90.0);
    }
    GdipClosePathFigure(path);
    path
}

unsafe fn fill_round(
    graphics: *mut GpGraphics,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    color: u32,
) {
    let mut brush = null_mut();
    if GdipCreateSolidFill(color, &mut brush) != 0 {
        return;
    }
    let path = round_path(x, y, width, height, radius);
    if !path.is_null() {
        GdipFillPath(graphics, brush.cast(), path);
        GdipDeletePath(path);
    }
    GdipDeleteBrush(brush.cast());
}

unsafe fn stroke_round(
    graphics: *mut GpGraphics,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    line_width: f32,
    color: u32,
) {
    let mut pen = null_mut();
    if GdipCreatePen1(color, line_width, 2, &mut pen) != 0 {
        return;
    }
    let path = round_path(x, y, width, height, radius);
    if !path.is_null() {
        GdipDrawPath(graphics, pen, path);
        GdipDeletePath(path);
    }
    GdipDeletePen(pen);
}

unsafe fn fill_circle(
    graphics: *mut GpGraphics,
    x: f32,
    y: f32,
    radius: f32,
    color: u32,
) {
    let mut brush = null_mut();
    if GdipCreateSolidFill(color, &mut brush) != 0 {
        return;
    }
    GdipFillEllipse(
        graphics,
        brush.cast(),
        x - radius,
        y - radius,
        radius * 2.0,
        radius * 2.0,
    );
    GdipDeleteBrush(brush.cast());
}

unsafe fn stroke_circle(
    graphics: *mut GpGraphics,
    x: f32,
    y: f32,
    radius: f32,
    line_width: f32,
    color: u32,
) {
    let mut pen = null_mut();
    if GdipCreatePen1(color, line_width, 2, &mut pen) != 0 {
        return;
    }
    GdipDrawEllipse(
        graphics,
        pen,
        x - radius,
        y - radius,
        radius * 2.0,
        radius * 2.0,
    );
    GdipDeletePen(pen);
}

unsafe fn draw_line(
    graphics: *mut GpGraphics,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    line_width: f32,
    color: u32,
) {
    let mut pen = null_mut();
    if GdipCreatePen1(color, line_width, 2, &mut pen) != 0 {
        return;
    }
    GdipDrawLine(graphics, pen, x1, y1, x2, y2);
    GdipDeletePen(pen);
}

unsafe fn draw_power(
    graphics: *mut GpGraphics,
    center_x: f32,
    center_y: f32,
    size: f32,
    color: u32,
) {
    let mut pen = null_mut();
    if GdipCreatePen1(color, size * 0.085, 2, &mut pen) != 0 {
        return;
    }
    let radius = size * 0.21;
    let arc_center_y = center_y + size * 0.02;
    GdipDrawArc(
        graphics,
        pen,
        center_x - radius,
        arc_center_y - radius,
        radius * 2.0,
        radius * 2.0,
        -50.0,
        280.0,
    );
    GdipDrawLine(
        graphics,
        pen,
        center_x,
        center_y - size * 0.24,
        center_x,
        center_y,
    );
    GdipDeletePen(pen);
}

fn dark_mode() -> bool {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    status == 0 && value == 0
}

fn position(owner: HWND, width: i32, height: i32, scale: f32) -> Option<(i32, i32)> {
    unsafe {
        let mut cursor = POINT { x: 0, y: 0 };
        windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor);
        let mut identifier: NOTIFYICONIDENTIFIER = zeroed();
        identifier.cbSize = size_of::<NOTIFYICONIDENTIFIER>() as u32;
        identifier.hWnd = owner;
        identifier.uID = ICON_ID;
        let mut icon: RECT = zeroed();
        let has_icon = Shell_NotifyIconGetRect(&identifier, &mut icon) >= 0
            && icon.right > icon.left
            && icon.bottom > icon.top;
        if !has_icon {
            let half = (8.0 * scale).round() as i32;
            icon = RECT {
                left: cursor.x - half,
                top: cursor.y - half,
                right: cursor.x + half,
                bottom: cursor.y + half,
            };
        }
        let center = POINT {
            x: (icon.left + icon.right) / 2,
            y: (icon.top + icon.bottom) / 2,
        };
        let monitor = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let work = if GetMonitorInfoW(monitor, &mut info) != 0 {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            }
        };
        let gap = ((SHADOW_SIZE + 6.0) * scale).round() as i32;
        let taskbar_bottom = center.y >= work.bottom;
        let taskbar_top = center.y < work.top;
        let taskbar_left = center.x < work.left;
        let taskbar_right = center.x >= work.right;
        let mut x = icon.right + gap;
        let mut y = center.y - height / 2;
        if taskbar_bottom || taskbar_top {
            if x + width + gap > work.right {
                x = icon.left - gap - width;
            }
            y = if taskbar_bottom {
                work.bottom - height - gap
            } else {
                work.top + gap
            };
        } else if taskbar_left || taskbar_right {
            x = if taskbar_right {
                work.right - width - gap
            } else {
                work.left + gap
            };
            y = icon.top + (icon.bottom - icon.top - height) / 2;
        } else if x + width + gap > work.right {
            x = icon.left - gap - width;
        }
        let min_x = work.left + gap;
        let max_x = (work.right - width - gap).max(min_x);
        let min_y = work.top + gap;
        let max_y = (work.bottom - height - gap).max(min_y);
        Some((x.clamp(min_x, max_x), y.clamp(min_y, max_y)))
    }
}

fn present(hwnd: HWND, surface: &Surface, x: i32, y: i32) -> bool {
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return false;
        }
        let memory = CreateCompatibleDC(screen);
        if memory.is_null() {
            ReleaseDC(null_mut(), screen);
            return false;
        }
        let mut bitmap_info: BITMAPINFO = zeroed();
        bitmap_info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bitmap_info.bmiHeader.biWidth = surface.width;
        bitmap_info.bmiHeader.biHeight = -surface.height;
        bitmap_info.bmiHeader.biPlanes = 1;
        bitmap_info.bmiHeader.biBitCount = 32;
        bitmap_info.bmiHeader.biCompression = BI_RGB as u32;
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(
            memory,
            &bitmap_info,
            DIB_RGB_COLORS,
            &mut bits,
            null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(memory);
            ReleaseDC(null_mut(), screen);
            return false;
        }
        std::ptr::copy_nonoverlapping(
            surface.pixels.as_ptr(),
            bits.cast::<u8>(),
            surface.pixels.len(),
        );
        let old = SelectObject(memory, bitmap);
        let destination = POINT { x, y };
        let size = windows_sys::Win32::Foundation::SIZE {
            cx: surface.width,
            cy: surface.height,
        };
        let source = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let updated = UpdateLayeredWindow(
            hwnd,
            screen,
            &destination,
            &size,
            memory,
            &source,
            0,
            &blend,
            ULW_ALPHA,
        ) != 0;
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        updated
    }
}
