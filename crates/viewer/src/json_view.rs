use crate::json::{Json, Kind, SHOWN, Spot};
use crate::system::{self, point};
use anyhow::{Result, anyhow};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use windows::Win32::Foundation::{COLORREF, D2DERR_RECREATE_TARGET, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HDC, InvalidateRect, PAINTSTRUCT, ScreenToClient};
use windows::Win32::System::SystemServices::MK_SHIFT;
use windows::Win32::UI::Controls::{SetScrollInfo, SetWindowTheme};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{IUnknown, Interface, PCWSTR, w};
use windows_numerics::Vector2;

const CLASS: PCWSTR = w!("FocusViewerJson");
const FONT: f32 = 13.0;
const PADDING: f32 = 10.0;
const COPY: usize = 1;
const SELECT_ALL: usize = 2;

struct Colors {
    background: [u8; 3],
    kinds: [[u8; 3]; 7],
    numbers: [u8; 3],
    selection: [u8; 3],
    resting: [u8; 3],
}

fn colors(dark: bool) -> Colors {
    if dark {
        Colors {
            background: [0x1b, 0x1c, 0x1f],
            kinds: [[0x9c, 0xdc, 0xfe], [0xce, 0x91, 0x78], [0xb5, 0xce, 0xa8], [0x56, 0x9c, 0xd6], [0xa0, 0xa4, 0xab], [0x6a, 0x99, 0x55], [0xd4, 0xd4, 0xd4]],
            numbers: [0x6e, 0x73, 0x7a],
            selection: [0x26, 0x4f, 0x78],
            resting: [0x3a, 0x3d, 0x41],
        }
    } else {
        Colors {
            background: [0xfa, 0xfa, 0xfb],
            kinds: [[0x04, 0x51, 0xa5], [0xa3, 0x15, 0x15], [0x09, 0x86, 0x58], [0x00, 0x00, 0xff], [0x55, 0x58, 0x5e], [0x00, 0x80, 0x00], [0x1f, 0x1f, 0x1f]],
            numbers: [0x8c, 0x8f, 0x94],
            selection: [0xad, 0xd6, 0xff],
            resting: [0xe5, 0xeb, 0xf1],
        }
    }
}

fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Key => 0,
        Kind::Text => 1,
        Kind::Number => 2,
        Kind::Word => 3,
        Kind::Mark => 4,
        Kind::Comment => 5,
        Kind::Plain => 6,
    }
}

fn color([r, g, b]: [u8; 3]) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

struct State {
    window: HWND,
    json: Json,
    dark: bool,
    folded: BTreeSet<usize>,
    rows: Vec<usize>,
    top: i32,
    left: i32,
    anchor: Spot,
    caret: Spot,
    dragging: bool,
    focused: bool,
    factory: ID2D1Factory,
    writer: IDWriteFactory,
    format: IDWriteTextFormat,
    numbers: IDWriteTextFormat,
    target: Option<ID2D1HwndRenderTarget>,
    scale: f32,
    line: i32,
    glyph: f32,
    rise: f32,
    widest: f32,
}

impl State {
    fn new(window: HWND, json: Json, dark: bool) -> Result<Self> {
        let factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let writer: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let (format, numbers) = (Self::font(&writer, 1.0)?, Self::font(&writer, 1.0)?);
        let rows = json.rows(&BTreeSet::new());
        let mut state = Self { window, json, dark, folded: BTreeSet::new(), rows, top: 0, left: 0, anchor: Spot::default(), caret: Spot::default(), dragging: false, focused: false, factory, writer, format, numbers, target: None, scale: 1.0, line: 1, glyph: 1.0, rise: 0.0, widest: 0.0 };
        state.measure()?;
        Ok(state)
    }

    fn font(writer: &IDWriteFactory, scale: f32) -> Result<IDWriteTextFormat> {
        Ok(unsafe { writer.CreateTextFormat(w!("Consolas"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, FONT * scale, w!(""))? })
    }

    fn measure(&mut self) -> Result<()> {
        self.scale = unsafe { GetDpiForWindow(self.window) }.max(96) as f32 / 96.0;
        self.format = Self::font(&self.writer, self.scale)?;
        self.numbers = Self::font(&self.writer, self.scale)?;
        unsafe {
            self.format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            self.numbers.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            self.numbers.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        }
        let layout = unsafe { self.writer.CreateTextLayout(&utf16("0"), &self.format, 1000.0, 1000.0)? };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut metrics)? };
        self.glyph = metrics.widthIncludingTrailingWhitespace;
        self.line = (FONT * 1.45 * self.scale).round().max(metrics.height.ceil()) as i32;
        self.rise = ((self.line as f32 - metrics.height) / 2.0).round();
        self.refresh();
        Ok(())
    }

    fn refresh(&mut self) {
        self.rows = self.json.rows(&self.folded);
        let longest = (0..self.json.lines.len()).map(|line| self.json.length(line).min(SHOWN + 1)).max().unwrap_or(0);
        self.widest = longest as f32 * self.glyph;
        let end = self.json.end();
        for spot in [&mut self.anchor, &mut self.caret] {
            if *spot > end {
                *spot = end;
            }
            spot.column = spot.column.min(self.json.length(spot.line));
        }
    }

    fn padding(&self) -> f32 {
        (PADDING * self.scale).round()
    }

    fn digits(&self) -> usize {
        self.json.lines.len().to_string().len()
    }

    fn gutter(&self) -> f32 {
        (self.padding() * 2.0 + self.digits() as f32 * self.glyph + self.glyph * 2.0).round()
    }

    fn text_x(&self) -> f32 {
        self.gutter() + self.padding() / 2.0 - self.left as f32
    }

    fn row_y(&self, row: usize) -> f32 {
        self.padding() + (row as i32 * self.line - self.top) as f32
    }

    fn size(&self) -> (i32, i32) {
        let mut area = RECT::default();
        let _ = unsafe { GetClientRect(self.window, &mut area) };
        (area.right, area.bottom)
    }

    fn content(&self) -> (i32, i32) {
        let padding = self.padding() as i32;
        ((self.gutter() + self.widest) as i32 + padding * 3, self.rows.len() as i32 * self.line + padding * 2)
    }

    fn clamp(&mut self) {
        let ((width, height), (wide, tall)) = (self.size(), self.content());
        self.top = self.top.clamp(0, (tall - height).max(0));
        self.left = self.left.clamp(0, (wide - width).max(0));
    }

    fn layout(&self, text: &str) -> Result<IDWriteTextLayout> {
        Ok(unsafe { self.writer.CreateTextLayout(&utf16(text), &self.format, 1_000_000.0, self.line as f32)? })
    }

    fn row_at(&self, y: i32) -> usize {
        let row = (y + self.top - self.padding() as i32).div_euclid(self.line);
        row.clamp(0, self.rows.len() as i32 - 1) as usize
    }

    fn spot(&self, x: i32, y: i32) -> Spot {
        let line = self.rows[self.row_at(y)];
        if (x as f32) < self.gutter() {
            return Spot { line, column: 0 };
        }
        let (text, _) = self.json.shown(line, self.folded.contains(&line));
        let column = self
            .layout(&text)
            .and_then(|layout| {
                let (mut trailing, mut inside, mut metrics) = (Default::default(), Default::default(), DWRITE_HIT_TEST_METRICS::default());
                unsafe { layout.HitTestPoint(x as f32 - self.text_x(), self.line as f32 / 2.0, &mut trailing, &mut inside, &mut metrics)? };
                Ok(metrics.textPosition as usize + if trailing.as_bool() { metrics.length as usize } else { 0 })
            })
            .unwrap_or(0);
        Spot { line, column: column.min(self.json.length(line)) }
    }

    fn fold_at(&self, x: i32, y: i32) -> Option<usize> {
        let line = self.rows[self.row_at(y)];
        ((x as f32) < self.gutter() && self.json.folds[line].is_some()).then_some(line)
    }

    fn toggle(&mut self, line: usize) {
        if !self.folded.remove(&line) {
            self.folded.insert(line);
        }
        self.refresh();
    }

    fn selected(&self) -> String {
        self.json.between(self.anchor, self.caret)
    }

    fn column_x(layout: &IDWriteTextLayout, column: usize) -> f32 {
        let (mut x, mut y, mut metrics) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
        let _ = unsafe { layout.HitTestTextPosition(column as u32, false, &mut x, &mut y, &mut metrics) };
        x
    }

    fn paint(&mut self) -> Result<()> {
        let (width, height) = self.size();
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        let size = D2D_SIZE_U { width: width as u32, height: height as u32 };
        let target = match &self.target {
            Some(target) => {
                unsafe { target.Resize(&size)? };
                target.clone()
            }
            None => {
                let properties = D2D1_RENDER_TARGET_PROPERTIES { dpiX: 96.0, dpiY: 96.0, ..Default::default() };
                let place = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd: self.window, pixelSize: size, presentOptions: D2D1_PRESENT_OPTIONS_NONE };
                self.target.insert(unsafe { self.factory.CreateHwndRenderTarget(&properties, &place)? }).clone()
            }
        };
        let colors = colors(self.dark);
        let result = unsafe { self.draw(&target, &colors, width as f32, height as f32) };
        if let Err(error) = &result
            && error.downcast_ref::<windows::core::Error>().is_some_and(|error| error.code() == D2DERR_RECREATE_TARGET)
        {
            self.target = None;
            return Ok(());
        }
        result
    }

    unsafe fn draw(&self, target: &ID2D1HwndRenderTarget, colors: &Colors, width: f32, height: f32) -> Result<()> {
        unsafe {
            let brush = |rgb: [u8; 3]| target.CreateSolidColorBrush(&color(rgb), None);
            let kinds: Vec<IUnknown> = colors.kinds.iter().map(|rgb| brush(*rgb).and_then(|brush| brush.cast::<IUnknown>())).collect::<windows::core::Result<_>>()?;
            let plain = brush(colors.kinds[kind_index(Kind::Plain)])?;
            let numbers = brush(colors.numbers)?;
            let selection = brush(if self.focused { colors.selection } else { colors.resting })?;
            let (from, to) = if self.anchor <= self.caret { (self.anchor, self.caret) } else { (self.caret, self.anchor) };
            let first = self.row_at(0);
            let last = (self.row_at(height as i32) + 1).min(self.rows.len());
            let gutter = self.gutter();
            target.BeginDraw();
            target.Clear(Some(&color(colors.background)));
            target.PushAxisAlignedClip(&D2D_RECT_F { left: gutter, top: 0.0, right: width, bottom: height }, D2D1_ANTIALIAS_MODE_ALIASED);
            for row in first..last {
                let line = self.rows[row];
                let folded = self.folded.contains(&line);
                let (text, spans) = self.json.shown(line, folded);
                let layout = self.layout(&text)?;
                for (kind, start, end) in &spans {
                    layout.SetDrawingEffect(&kinds[kind_index(*kind)], DWRITE_TEXT_RANGE { startPosition: *start as u32, length: (*end - *start) as u32 })?;
                }
                let y = self.row_y(row);
                if from != to && line >= from.line && line <= to.line {
                    let start = if line == from.line { from.column } else { 0 };
                    let hidden_end = self.json.folds[line].filter(|_| folded).unwrap_or(line);
                    let end = if line == to.line { to.column } else { self.json.length(line) };
                    let beyond = line != to.line && to.line > hidden_end;
                    let start_x = Self::column_x(&layout, start);
                    let end_x = Self::column_x(&layout, if folded && to.line > line { text.encode_utf16().count() } else { end });
                    let extra = if beyond { self.glyph / 2.0 } else { 0.0 };
                    let rect = D2D_RECT_F { left: self.text_x() + start_x, top: y, right: self.text_x() + end_x + extra, bottom: y + self.line as f32 };
                    target.FillRectangle(&rect, &selection);
                }
                target.DrawTextLayout(Vector2 { X: self.text_x(), Y: y + self.rise }, &layout, &plain, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
            target.PopAxisAlignedClip();
            let padding = self.padding();
            let number_width = self.digits() as f32 * self.glyph;
            for row in first..last {
                let line = self.rows[row];
                let y = self.row_y(row) + self.rise;
                let label = utf16(&(line + 1).to_string());
                target.DrawText(&label, &self.numbers, &D2D_RECT_F { left: padding, top: y, right: padding + number_width, bottom: y + self.line as f32 }, &numbers, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                if self.json.folds[line].is_some() {
                    let arrow = utf16(if self.folded.contains(&line) { "\u{25B8}" } else { "\u{25BE}" });
                    let left = padding * 1.5 + number_width;
                    target.DrawText(&arrow, &self.format, &D2D_RECT_F { left, top: y, right: left + self.glyph * 2.0, bottom: y + self.line as f32 }, &numbers, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
            target.EndDraw(None, None)?;
        }
        Ok(())
    }
}

unsafe fn cell_of<'a>(window: HWND) -> Option<&'a RefCell<State>> {
    let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<State>;
    unsafe { pointer.as_ref() }
}

#[cfg(test)]
thread_local! {
    pub static REDRAWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn redraw(window: HWND) {
    #[cfg(test)]
    REDRAWS.set(REDRAWS.get() + 1);
    let _ = unsafe { InvalidateRect(Some(window), None, false) };
}

fn update(window: HWND) {
    let Some(cell) = (unsafe { cell_of(window) }) else { return };
    let (vertical, horizontal, dark) = {
        let Ok(mut state) = cell.try_borrow_mut() else { return };
        state.clamp();
        let ((width, height), (wide, tall)) = (state.size(), state.content());
        let info = |most: i32, page: i32, at: i32| SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_RANGE | SIF_PAGE | SIF_POS, nMin: 0, nMax: most - 1, nPage: page.max(0) as u32, nPos: at, nTrackPos: 0 };
        (info(tall, height, state.top), info(wide, width, state.left), state.dark)
    };
    unsafe {
        let _ = SetWindowTheme(window, if dark { w!("DarkMode_Explorer") } else { w!("Explorer") }, PCWSTR::null());
        SetScrollInfo(window, SB_VERT, &vertical, true);
        SetScrollInfo(window, SB_HORZ, &horizontal, true);
    }
    redraw(window);
}

fn with_state(window: HWND, change: impl FnOnce(&mut State)) {
    if let Some(cell) = unsafe { cell_of(window) }
        && let Ok(mut state) = cell.try_borrow_mut()
    {
        change(&mut state);
    }
}

fn scroll(window: HWND, change: impl FnOnce(&mut State)) {
    with_state(window, change);
    update(window);
}

fn track(window: HWND, bar: SCROLLBAR_CONSTANTS) -> i32 {
    let mut info = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_TRACKPOS, ..Default::default() };
    let _ = unsafe { GetScrollInfo(window, bar, &mut info) };
    info.nTrackPos
}

fn copy(window: HWND) {
    let text = unsafe { cell_of(window) }.map(|cell| cell.borrow().selected()).unwrap_or_default();
    if !text.is_empty() {
        let _ = system::copy_text(window, &text);
    }
}

fn select_all(window: HWND) {
    scroll(window, |state| {
        state.anchor = Spot::default();
        state.caret = state.json.end();
    });
}

fn menu(window: HWND, lparam: LPARAM) {
    let has_selection = unsafe { cell_of(window) }.is_some_and(|cell| cell.borrow().anchor != cell.borrow().caret);
    let (mut x, mut y) = point(lparam);
    if lparam.0 == -1 {
        let mut at = POINT::default();
        let _ = unsafe { ClientToScreen(window, &mut at) };
        (x, y) = (at.x, at.y);
    }
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, if has_selection { MF_STRING } else { MF_STRING | MF_GRAYED }, COPY, w!("Copy\tCtrl+C"));
        let _ = AppendMenuW(menu, MF_STRING, SELECT_ALL, w!("Select all\tCtrl+A"));
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, None, window, None).0 as usize;
        let _ = DestroyMenu(menu);
        match chosen {
            COPY => copy(window),
            SELECT_ALL => select_all(window),
            _ => {}
        }
    }
}

fn pass_up(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match unsafe { GetParent(window) } {
        Ok(parent) => unsafe { SendMessageW(parent, message, Some(wparam), Some(lparam)) },
        Err(_) => LRESULT(0),
    }
}

fn key(window: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    let key = VIRTUAL_KEY(wparam.0 as u16);
    let page = |state: &State| (state.size().1 - state.line).max(state.line);
    match key {
        VK_A if ctrl => select_all(window),
        VK_C if ctrl => copy(window),
        VK_UP => scroll(window, |state| state.top -= state.line),
        VK_DOWN => scroll(window, |state| state.top += state.line),
        VK_PRIOR => scroll(window, |state| state.top -= page(state)),
        VK_NEXT => scroll(window, |state| state.top += page(state)),
        VK_HOME => scroll(window, |state| state.top = 0),
        VK_END => scroll(window, |state| state.top = i32::MAX / 2),
        _ => return pass_up(window, WM_KEYDOWN, wparam, lparam),
    }
    LRESULT(0)
}

fn mouse(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) {
    let Some(cell) = (unsafe { cell_of(window) }) else { return };
    let (x, y) = point(lparam);
    let shift = wparam.0 as u32 & MK_SHIFT.0 != 0;
    if matches!(message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
        let _ = unsafe { SetFocus(Some(window)) };
    }
    let capture = {
        let Ok(mut state) = cell.try_borrow_mut() else { return };
        match message {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if let Some(line) = state.fold_at(x, y) {
                    state.toggle(line);
                    None
                } else if message == WM_LBUTTONDBLCLK {
                    let spot = state.spot(x, y);
                    (state.anchor, state.caret) = state.json.word(spot);
                    None
                } else {
                    let spot = state.spot(x, y);
                    if !shift {
                        state.anchor = spot;
                    }
                    state.caret = spot;
                    state.dragging = true;
                    Some(true)
                }
            }
            WM_MOUSEMOVE if state.dragging => {
                let height = state.size().1;
                if y < 0 {
                    state.top -= state.line;
                } else if y > height {
                    state.top += state.line;
                }
                state.clamp();
                state.caret = state.spot(x, y);
                None
            }
            WM_LBUTTONUP if state.dragging => {
                state.dragging = false;
                Some(false)
            }
            _ => return,
        }
    };
    match capture {
        Some(true) => unsafe {
            SetCapture(window);
        },
        Some(false) => {
            let _ = unsafe { ReleaseCapture() };
        }
        None => {}
    }
    update(window);
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize) };
        if let Some(cell) = unsafe { cell_of(window) } {
            cell.borrow_mut().window = window;
        }
    }
    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            unsafe { BeginPaint(window, &mut paint) };
            with_state(window, |state| {
                let _ = state.paint();
            });
            let _ = unsafe { EndPaint(window, &paint) };
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let dark = unsafe { cell_of(window) }.and_then(|cell| cell.try_borrow().ok().map(|state| state.dark)).unwrap_or(true);
            let [r, g, b] = colors(dark).background.map(u32::from);
            let mut area = RECT::default();
            unsafe {
                let _ = GetClientRect(window, &mut area);
                let brush = CreateSolidBrush(COLORREF(r | g << 8 | b << 16));
                FillRect(HDC(wparam.0 as *mut c_void), &area, brush);
                let _ = DeleteObject(brush.into());
            }
            LRESULT(1)
        }
        WM_SIZE => {
            update(window);
            LRESULT(0)
        }
        WM_DPICHANGED_AFTERPARENT => {
            with_state(window, |state| {
                let _ = state.measure();
            });
            update(window);
            LRESULT(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            with_state(window, |state| state.focused = message == WM_SETFOCUS);
            redraw(window);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_LBUTTONUP => {
            mouse(window, message, wparam, lparam);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_state(window, |state| state.dragging = false);
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = (wparam.0 >> 16) as i16 as i32;
            let sideways = message == WM_MOUSEHWHEEL || wparam.0 as u32 & MK_SHIFT.0 != 0;
            scroll(window, |state| {
                let step = state.line * 3 * delta / 120;
                match (sideways, message == WM_MOUSEHWHEEL) {
                    (true, true) => state.left += step,
                    (true, false) => state.left -= step,
                    _ => state.top -= step,
                }
            });
            LRESULT(0)
        }
        WM_VSCROLL | WM_HSCROLL => {
            let vertical = message == WM_VSCROLL;
            let tracked = track(window, if vertical { SB_VERT } else { SB_HORZ });
            scroll(window, |state| {
                let (step, page) = if vertical { (state.line, state.size().1) } else { (state.glyph as i32 * 4, state.size().0) };
                let at = if vertical { &mut state.top } else { &mut state.left };
                match SCROLLBAR_COMMAND(wparam.0 as u16 as i32) {
                    SB_LINEUP => *at -= step,
                    SB_LINEDOWN => *at += step,
                    SB_PAGEUP => *at -= page,
                    SB_PAGEDOWN => *at += page,
                    SB_THUMBTRACK | SB_THUMBPOSITION => *at = tracked,
                    SB_TOP => *at = 0,
                    SB_BOTTOM => *at = i32::MAX / 2,
                    _ => {}
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => key(window, wparam, lparam),
        WM_SYSKEYDOWN => pass_up(window, message, wparam, lparam),
        WM_CHAR => LRESULT(0),
        WM_CONTEXTMENU => {
            menu(window, lparam);
            LRESULT(0)
        }
        WM_SETCURSOR if lparam.0 as u16 as u32 == HTCLIENT => {
            let mut at = POINT::default();
            let over_gutter = unsafe { GetCursorPos(&mut at).is_ok() && ScreenToClient(window, &mut at).as_bool() } && unsafe { cell_of(window) }.and_then(|cell| cell.try_borrow().ok().map(|state| (at.x as f32) < state.gutter())).unwrap_or(false);
            let _ = unsafe { LoadCursorW(None, if over_gutter { IDC_ARROW } else { IDC_IBEAM }).map(|cursor| SetCursor(Some(cursor))) };
            LRESULT(1)
        }
        WM_NCDESTROY => {
            let pointer = unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, 0) } as *mut RefCell<State>;
            if !pointer.is_null() {
                drop(unsafe { Box::from_raw(pointer) });
            }
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

pub struct TextView {
    pub window: HWND,
}

impl TextView {
    pub fn new(parent: HWND, json: Json, dark: bool) -> Result<Self> {
        let module = crate::window::instance();
        let mut area = RECT::default();
        unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(window_proc),
                hInstance: module.into(),
                hCursor: LoadCursorW(None, IDC_IBEAM)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            let _ = GetClientRect(parent, &mut area);
            let state = State::new(parent, json, dark)?;
            let pointer = Box::into_raw(Box::new(RefCell::new(state)));
            let style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_HSCROLL;
            let made = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, PCWSTR::null(), style, 0, 0, area.right, area.bottom, Some(parent), None, Some(module.into()), Some(pointer as *const c_void));
            let window = match made {
                Ok(window) => window,
                Err(error) => {
                    drop(Box::from_raw(pointer));
                    return Err(anyhow!(error).context("the text view could not be made"));
                }
            };
            cell_of(window).ok_or_else(|| anyhow!("the text view could not be set up"))?.borrow_mut().measure()?;
            update(window);
            Ok(Self { window })
        }
    }

    fn with(&self, change: impl FnOnce(&mut State)) {
        if let Some(cell) = unsafe { cell_of(self.window) } {
            change(&mut cell.borrow_mut());
        }
        update(self.window);
    }

    pub fn set(&self, json: Json) {
        self.with(|state| {
            if json.lines.len() != state.json.lines.len() {
                state.folded.clear();
            }
            state.json = json;
            state.folded.retain(|line| state.json.folds[*line].is_some());
            state.refresh();
        });
    }

    pub fn set_dark(&self, dark: bool) {
        self.with(|state| state.dark = dark);
    }

    pub fn fit(&self) {
        unsafe {
            let Ok(parent) = GetParent(self.window) else { return };
            let mut area = RECT::default();
            let _ = GetClientRect(parent, &mut area);
            let _ = SetWindowPos(self.window, None, 0, 0, area.right, area.bottom, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    #[cfg(test)]
    pub fn rows(&self) -> usize {
        unsafe { cell_of(self.window) }.map_or(0, |cell| cell.borrow().rows.len())
    }

    #[cfg(test)]
    pub fn selected(&self) -> String {
        unsafe { cell_of(self.window) }.map(|cell| cell.borrow().selected()).unwrap_or_default()
    }

    #[cfg(test)]
    pub fn place_of(&self, line: usize, column: usize) -> (i32, i32) {
        let cell = unsafe { cell_of(self.window) }.expect("the text view is gone");
        let state = cell.borrow();
        let row = state.rows.iter().position(|shown| *shown == line).expect("the line is hidden");
        let (text, _) = state.json.shown(line, state.folded.contains(&line));
        let x = state.layout(&text).map(|layout| State::column_x(&layout, column)).unwrap_or(0.0) + state.text_x();
        (x.round() as i32 + 1, (state.row_y(row) + state.line as f32 / 2.0) as i32)
    }

    #[cfg(test)]
    pub fn gutter_of(&self, line: usize) -> (i32, i32) {
        let (_, y) = self.place_of(line, 0);
        let cell = unsafe { cell_of(self.window) }.expect("the text view is gone");
        ((cell.borrow().gutter() - 4.0) as i32, y)
    }
}

impl Drop for TextView {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.window) };
    }
}
