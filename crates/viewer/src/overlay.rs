use anyhow::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::core::{BOOL, PCWSTR, w};
use windows_numerics::Vector2;

const MARGIN: f32 = 12.0;
const PADDING: f32 = 10.0;
const WIDEST: f32 = 560.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    TopLeft,
    BottomLeft,
    BottomRight,
    Middle,
    Under { middle: f32, top: f32, width: f32 },
    Hint { middle: f32, top: f32, width: f32 },
}

pub struct Note {
    pub place: Place,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Plain,
    Hot,
    Pressed,
}

pub struct Button {
    pub place: [f32; 4],
    pub text: &'static str,
    pub look: Look,
    pub accent: bool,
}

pub struct Overlay {
    factory: ID2D1Factory,
    writer: IDWriteFactory,
    format: IDWriteTextFormat,
    control: IDWriteTextFormat,
}

const BUTTON_RADIUS: f32 = 4.0;
const CONTROL_FONTS: [PCWSTR; 2] = [w!("Segoe UI Variable Text"), w!("Segoe UI")];

struct Paint {
    fill: D2D1_COLOR_F,
    ink: D2D1_COLOR_F,
    edge: [D2D1_COLOR_F; 2],
    edge_from_top: bool,
}

fn argb(value: u32) -> D2D1_COLOR_F {
    let [a, r, g, b] = value.to_be_bytes().map(|channel| channel as f32 / 255.0);
    D2D1_COLOR_F { r, g, b, a }
}

fn hint_ink(dark: bool) -> D2D1_COLOR_F {
    argb(if dark { 0xc5ffffff } else { 0x9e000000 })
}

// The colours have to match lib/native/Microsoft.UI/Themes/generic.xaml in the microsoft.windowsappsdk.winui package.
fn paint(button: &Button, dark: bool) -> Result<Paint> {
    let pick = |[plain, hot, pressed]: [u32; 3]| match button.look {
        Look::Plain => plain,
        Look::Hot => hot,
        Look::Pressed => pressed,
    };
    if !button.accent {
        let (fill, ink, strong, weak) = if dark { ([0x0fffffff, 0x15ffffff, 0x08ffffff], [0xffffffff, 0xffffffff, 0xc5ffffff], 0x18ffffff, 0x12ffffff) } else { ([0xb3ffffff, 0x80f9f9f9, 0x4df9f9f9], [0xe4000000, 0xe4000000, 0x9e000000], 0x29000000, 0x0f000000) };
        return Ok(Paint { fill: argb(pick(fill)), ink: argb(pick(ink)), edge: [argb(pick([strong, strong, weak])), argb(weak)], edge_from_top: dark });
    }
    let accent = UISettings::new()?.GetColorValue(if dark { UIColorType::AccentLight2 } else { UIColorType::AccentDark1 })?;
    let fill = u32::from_be_bytes([pick([255, 230, 204]) as u8, accent.R, accent.G, accent.B]);
    let (ink, strong) = if dark { ([0xff000000, 0xff000000, 0x80000000], 0x23000000) } else { ([0xffffffff, 0xffffffff, 0xb3ffffff], 0x66000000) };
    Ok(Paint { fill: argb(fill), ink: argb(pick(ink)), edge: [argb(pick([strong, strong, 0])), argb(pick([0x14ffffff, 0x14ffffff, 0]))], edge_from_top: false })
}

fn color(value: f32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: value, g: value, b: value, a: alpha }
}

impl Overlay {
    pub fn new() -> Result<Self> {
        unsafe {
            let writer: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = writer.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 13.0, w!(""))?;
            let mut fonts = None;
            writer.GetSystemFontCollection(&mut fonts, false)?;
            let installed = |name: &PCWSTR| {
                let (mut index, mut exists) = (0, BOOL(0));
                fonts.as_ref().is_some_and(|fonts| fonts.FindFamilyName(*name, &mut index, &mut exists).is_ok()) && exists.as_bool()
            };
            let font = CONTROL_FONTS.into_iter().find(installed).unwrap_or(CONTROL_FONTS[1]);
            let control = writer.CreateTextFormat(font, None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 14.0, w!(""))?;
            Ok(Self { factory: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?, writer, format, control })
        }
    }

    pub fn draw(&self, surface: &IDXGISurface, size: (u32, u32), dpi: f32, dark: bool, notes: &[Note], buttons: &[Button]) -> Result<()> {
        let properties = D2D1_RENDER_TARGET_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE }, dpiX: dpi, dpiY: dpi, ..Default::default() };
        let (width, height) = (size.0 as f32 * 96.0 / dpi, size.1 as f32 * 96.0 / dpi);
        let (paper, ink) = if dark { (color(0.08, 0.78), color(0.93, 1.0)) } else { (color(1.0, 0.82), color(0.1, 1.0)) };
        unsafe {
            let target = self.factory.CreateDxgiSurfaceRenderTarget(surface, &properties)?;
            let paper = target.CreateSolidColorBrush(&paper, None)?;
            let ink = target.CreateSolidColorBrush(&ink, None)?;
            let hint = target.CreateSolidColorBrush(&hint_ink(dark), None)?;
            target.BeginDraw();
            for note in notes {
                let text: Vec<u16> = note.text.encode_utf16().collect();
                if let Place::Under { middle, top, width } | Place::Hint { middle, top, width } = note.place {
                    let (format, ink) = if matches!(note.place, Place::Hint { .. }) { (&self.control, &hint) } else { (&self.format, &ink) };
                    let to_dip = 96.0 / dpi;
                    let layout = self.writer.CreateTextLayout(&text, format, width * to_dip, f32::MAX)?;
                    layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                    let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                    layout.SetTrimming(&trimming, &self.writer.CreateEllipsisTrimmingSign(&layout)?)?;
                    target.DrawTextLayout(Vector2 { X: ((middle - width / 2.0) * to_dip).round(), Y: (top * to_dip).round() }, &layout, ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    continue;
                }
                let room = (width - (MARGIN + PADDING) * 2.0).clamp(1.0, WIDEST);
                let layout = self.writer.CreateTextLayout(&text, &self.format, room, f32::MAX)?;
                let mut metrics = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut metrics)?;
                let (w, h) = (metrics.width.ceil() + PADDING * 2.0, metrics.height.ceil() + PADDING * 2.0);
                let (left, top) = match note.place {
                    Place::TopLeft => (MARGIN, MARGIN),
                    Place::BottomLeft => (MARGIN, height - MARGIN - h),
                    Place::BottomRight => (width - MARGIN - w, height - MARGIN - h),
                    Place::Middle | Place::Under { .. } | Place::Hint { .. } => ((width - w) / 2.0, (height - h) / 2.0),
                };
                let (left, top) = (left.round(), top.round());
                let rect = D2D_RECT_F { left, top, right: left + w, bottom: top + h };
                target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 6.0, radiusY: 6.0 }, &paper);
                target.DrawTextLayout(Vector2 { X: left + PADDING, Y: top + PADDING }, &layout, &ink, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            for button in buttons {
                let Paint { fill, ink, edge, edge_from_top } = paint(button, dark)?;
                let [left, top, right, bottom] = button.place.map(|edge| edge * 96.0 / dpi);
                let shape = |inset: f32| D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: left + inset, top: top + inset, right: right - inset, bottom: bottom - inset }, radiusX: BUTTON_RADIUS - inset, radiusY: BUTTON_RADIUS - inset };
                target.FillRoundedRectangle(&shape(if button.accent { 0.0 } else { 1.0 }), &target.CreateSolidColorBrush(&fill, None)?);
                let stops = [D2D1_GRADIENT_STOP { position: 0.33, color: edge[0] }, D2D1_GRADIENT_STOP { position: 1.0, color: edge[1] }];
                let stops = target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
                let (start, end) = if edge_from_top { (top, top + 3.0) } else { (bottom, bottom - 3.0) };
                let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: left, Y: start }, endPoint: Vector2 { X: left, Y: end } };
                target.DrawRoundedRectangle(&shape(0.5), &target.CreateLinearGradientBrush(&line, None, &stops)?, 1.0, None);
                let text: Vec<u16> = button.text.encode_utf16().collect();
                let layout = self.writer.CreateTextLayout(&text, &self.control, right - left, bottom - top - 1.0)?;
                layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                target.DrawTextLayout(Vector2 { X: left, Y: top }, &layout, &target.CreateSolidColorBrush(&ink, None)?, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
            target.EndDraw(None, None)?;
        }
        Ok(())
    }
}
