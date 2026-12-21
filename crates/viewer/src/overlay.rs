use anyhow::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::core::w;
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
}

pub struct Note {
    pub place: Place,
    pub text: String,
}

pub struct Overlay {
    factory: ID2D1Factory,
    writer: IDWriteFactory,
    format: IDWriteTextFormat,
}

fn color(value: f32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: value, g: value, b: value, a: alpha }
}

impl Overlay {
    pub fn new() -> Result<Self> {
        unsafe {
            let writer: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = writer.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 13.0, w!(""))?;
            Ok(Self { factory: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?, writer, format })
        }
    }

    pub fn draw(&self, surface: &IDXGISurface, size: (u32, u32), dpi: f32, dark: bool, notes: &[Note]) -> Result<()> {
        let properties = D2D1_RENDER_TARGET_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE }, dpiX: dpi, dpiY: dpi, ..Default::default() };
        let (width, height) = (size.0 as f32 * 96.0 / dpi, size.1 as f32 * 96.0 / dpi);
        let (paper, ink) = if dark { (color(0.08, 0.78), color(0.93, 1.0)) } else { (color(1.0, 0.82), color(0.1, 1.0)) };
        unsafe {
            let target = self.factory.CreateDxgiSurfaceRenderTarget(surface, &properties)?;
            let paper = target.CreateSolidColorBrush(&paper, None)?;
            let ink = target.CreateSolidColorBrush(&ink, None)?;
            target.BeginDraw();
            for note in notes {
                let text: Vec<u16> = note.text.encode_utf16().collect();
                if let Place::Under { middle, top, width } = note.place {
                    let to_dip = 96.0 / dpi;
                    let layout = self.writer.CreateTextLayout(&text, &self.format, width * to_dip, f32::MAX)?;
                    layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                    let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                    layout.SetTrimming(&trimming, &self.writer.CreateEllipsisTrimmingSign(&layout)?)?;
                    target.DrawTextLayout(Vector2 { X: ((middle - width / 2.0) * to_dip).round(), Y: (top * to_dip).round() }, &layout, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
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
                    Place::Middle | Place::Under { .. } => ((width - w) / 2.0, (height - h) / 2.0),
                };
                let (left, top) = (left.round(), top.round());
                let rect = D2D_RECT_F { left, top, right: left + w, bottom: top + h };
                target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 6.0, radiusY: 6.0 }, &paper);
                target.DrawTextLayout(Vector2 { X: left + PADDING, Y: top + PADDING }, &layout, &ink, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
            target.EndDraw(None, None)?;
        }
        Ok(())
    }
}
