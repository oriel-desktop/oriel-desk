//! Pictures of glyphs that are drawn rather than outlined: COLRv1, the
//! way of colour fonts such as Noto Color Emoji as Fedora ships it. A
//! glyph of such a font is a small program of fills, clips and layers,
//! which the rasterizer behind cosmic-text does not run: it finds the
//! glyph empty, and the word shows as nothing. skrifa reads the program
//! and tells of each step, and the steps are done here with tiny-skia.
//!
//! Colour fonts of bitmaps, and of the older COLRv0, are not for this
//! module: the rasterizer draws those itself.

use std::collections::HashMap;

use cosmic_text::{CacheKey, Color, Fallback, FontSystem, PlatformFallback};
use skrifa::color::{
    Brush, ColorGlyphFormat, ColorPainter, ColorStop, CompositeMode, Extend, Transform as Step,
};
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::BoundingBox;
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::raw::types::GlyphId;
use skrifa::{FontRef, MetadataProvider};
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, GradientStop, LinearGradient, Mask, Paint, PathBuilder,
    Pixmap, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, SweepGradient, Transform,
};

/// The fonts for what the font of the words lacks, as cosmic-text would
/// have them but for the emoji, which it asks for after DejaVu Sans:
/// that has black and white faces of its own, and takes those first.
struct EmojiBeforeDejaVu;

impl Fallback for EmojiBeforeDejaVu {
    fn common_fallback(&self) -> &[&'static str] {
        &[
            "Noto Sans",
            "Noto Color Emoji",
            "DejaVu Sans",
            "FreeSans",
            "Noto Sans Mono",
            "DejaVu Sans Mono",
            "FreeMono",
            "Noto Sans Symbols",
            "Noto Sans Symbols2",
        ]
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        PlatformFallback.forbidden_fallback()
    }

    fn script_fallback(&self, script: unicode_script::Script, locale: &str) -> &[&'static str] {
        PlatformFallback.script_fallback(script, locale)
    }
}

/// The system's fonts, with emoji in colour.
pub fn font_system() -> FontSystem {
    let (locale, db) = FontSystem::new().into_locale_and_db();
    FontSystem::new_with_locale_and_db_and_fallback(locale, db, EmojiBeforeDejaVu)
}

/// A glyph's picture, and where it goes from the point the glyph is
/// placed at: to the right, and up.
pub struct Picture {
    pub pixmap: Pixmap,
    pub left: i32,
    pub top: i32,
}

/// The pictures drawn so far, and which glyphs have none: the panel is
/// drawn anew at every key, with mostly the same words.
#[derive(Default)]
pub struct Pictures(HashMap<(CacheKey, Color), Option<Picture>>);

impl Pictures {
    /// The picture of a glyph in a colour of text, if it is one to be
    /// drawn here. The colour counts because a font may say to fill
    /// with the colour of the text.
    pub fn get(
        &mut self,
        fonts: &mut FontSystem,
        glyph: CacheKey,
        text: Color,
    ) -> Option<&Picture> {
        let picture = self
            .0
            .entry((glyph, text))
            .or_insert_with(|| draw(fonts, glyph, text));
        picture.as_ref()
    }
}

fn draw(fonts: &mut FontSystem, glyph: CacheKey, text: Color) -> Option<Picture> {
    let index = fonts.db().face(glyph.font_id)?.index;
    let font = fonts.get_font(glyph.font_id, glyph.font_weight)?;
    let font = FontRef::from_index(font.data(), index).ok()?;
    let id = GlyphId::new(glyph.glyph_id.into());
    let color_glyph = font
        .color_glyphs()
        .get_with_format(id, ColorGlyphFormat::ColrV1)?;

    let size = f32::from_bits(glyph.font_size_bits);
    let scale = size / f32::from(font.head().ok()?.units_per_em());
    let at = LocationRef::default();
    let bounds = color_glyph.bounding_box(at, Size::new(size));
    // A font need not say how far a glyph reaches; an em and a half
    // from the corner of its square holds what any glyph may be expected
    // to draw.
    let bounds = bounds.unwrap_or(BoundingBox {
        x_min: -size / 4.0,
        y_min: -size / 4.0,
        x_max: size * 1.5,
        y_max: size * 1.5,
    });
    let (left, top) = (bounds.x_min.floor(), bounds.y_max.ceil());
    let width = (bounds.x_max.ceil() - left) as u32;
    let height = (top - bounds.y_min.floor()) as u32;

    let mut everywhere = Mask::new(width, height)?;
    everywhere.data_mut().fill(u8::MAX);
    // Fonts count in units of their own, upwards; pictures in pixels,
    // downwards.
    let start = Transform::from_row(scale, 0.0, 0.0, -scale, -left, top);
    let palettes = font.color_palettes();
    let palette = palettes.get(0)?;
    let mut painter = Painter {
        palette: palette
            .colors()
            .iter()
            .map(|c| tiny_skia::Color::from_rgba8(c.red, c.green, c.blue, c.alpha))
            .collect(),
        font: font.clone(),
        text: tiny_skia::Color::from_rgba8(text.r(), text.g(), text.b(), text.a()),
        transforms: vec![start],
        clips: vec![everywhere],
        layers: vec![(Pixmap::new(width, height)?, CompositeMode::SrcOver)],
    };
    color_glyph.paint(at, &mut painter).ok()?;
    let (pixmap, _) = painter.layers.pop()?;
    Some(Picture {
        pixmap,
        left: left as i32,
        top: top as i32,
    })
}

/// Does what a colour glyph says. There is always a transform, a clip
/// and a layer: the first of each, under what the glyph asks for, says
/// how the glyph goes into its picture.
struct Painter<'a> {
    font: FontRef<'a>,
    /// The first of the font's palettes.
    palette: Vec<tiny_skia::Color>,
    text: tiny_skia::Color,
    transforms: Vec<Transform>,
    clips: Vec<Mask>,
    layers: Vec<(Pixmap, CompositeMode)>,
}

impl Painter<'_> {
    fn transform(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    /// Narrows the clip by a shape.
    fn clip_to(&mut self, path: Option<tiny_skia::Path>) {
        let Some(mut clip) = self.clips.last().cloned() else {
            return;
        };
        match path {
            Some(path) => clip.intersect_path(&path, FillRule::Winding, true, self.transform()),
            // A shape of nothing, such as the glyph of a space, leaves
            // nothing inside.
            None => clip.clear(),
        }
        self.clips.push(clip);
    }

    /// A colour of the palette; any other number means that of the text.
    fn color(&self, palette_index: u16, alpha: f32) -> tiny_skia::Color {
        let colors = self.palette.get(usize::from(palette_index));
        let mut color = colors.copied().unwrap_or(self.text);
        color.apply_opacity(alpha);
        color
    }

    fn stops(&self, stops: &[ColorStop]) -> Vec<GradientStop> {
        let stop =
            |s: &ColorStop| GradientStop::new(s.offset, self.color(s.palette_index, s.alpha));
        stops.iter().map(stop).collect()
    }

    fn shader(&self, brush: Brush<'_>) -> Option<Shader<'static>> {
        let point = |p: skrifa::raw::types::Point<f32>| Point::from_xy(p.x, p.y);
        let at = self.transform();
        match brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => Some(Shader::SolidColor(self.color(palette_index, alpha))),
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => {
                let stops = self.stops(color_stops);
                LinearGradient::new(point(p0), point(p1), stops, spread(extend), at)
            }
            // skrifa may leave a radius below nothing, of which only the
            // part above is to be drawn. Starting from a point comes
            // close enough for the small sizes of a panel.
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => {
                let stops = self.stops(color_stops);
                let (c0, r0, c1, r1) = (point(c0), r0.max(0.0), point(c1), r1.max(0.0));
                RadialGradient::new(c0, r0, c1, r1, stops, spread(extend), at)
            }
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => {
                let stops = self.stops(color_stops);
                let (center, mode) = (point(c0), spread(extend));
                SweepGradient::new(center, start_angle, end_angle, stops, mode, at)
            }
        }
    }
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, step: Step) {
        let step = Transform::from_row(step.xx, step.yx, step.xy, step.yy, step.dx, step.dy);
        self.transforms.push(self.transform().pre_concat(step));
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        let mut pen = Pen(PathBuilder::new());
        let outlines = self.font.outline_glyphs();
        let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
        let drawn = outlines.get(glyph).map(|o| o.draw(settings, &mut pen));
        let path = drawn.and_then(|drawn| drawn.ok()).and(pen.0.finish());
        self.clip_to(path);
    }

    fn push_clip_box(&mut self, clip: BoundingBox) {
        let rect = Rect::from_ltrb(clip.x_min, clip.y_min, clip.x_max, clip.y_max);
        self.clip_to(rect.map(PathBuilder::from_rect));
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let Some(shader) = self.shader(brush) else {
            return;
        };
        let (Some(clip), Some((pixmap, _))) = (self.clips.last(), self.layers.last_mut()) else {
            return;
        };
        let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
        let paint = Paint {
            shader,
            ..Paint::default()
        };
        if let Some(whole) = Rect::from_xywh(0.0, 0.0, width, height) {
            pixmap.fill_rect(whole, &paint, Transform::identity(), Some(clip));
        }
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        let Some((pixmap, _)) = self.layers.last() else {
            return;
        };
        if let Some(layer) = Pixmap::new(pixmap.width(), pixmap.height()) {
            self.layers.push((layer, mode));
        }
    }

    fn pop_layer(&mut self) {
        let Some((layer, mode)) = self.layers.pop() else {
            return;
        };
        let (Some(clip), Some((pixmap, _))) = (self.clips.last(), self.layers.last_mut()) else {
            return;
        };
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: blend(mode),
            quality: FilterQuality::Nearest,
        };
        pixmap.draw_pixmap(
            0,
            0,
            layer.as_ref(),
            &paint,
            Transform::identity(),
            Some(clip),
        );
    }
}

fn spread(extend: Extend) -> SpreadMode {
    match extend {
        Extend::Repeat => SpreadMode::Repeat,
        Extend::Reflect => SpreadMode::Reflect,
        _ => SpreadMode::Pad,
    }
}

fn blend(mode: CompositeMode) -> BlendMode {
    match mode {
        CompositeMode::Clear => BlendMode::Clear,
        CompositeMode::Src => BlendMode::Source,
        CompositeMode::Dest => BlendMode::Destination,
        CompositeMode::SrcOver => BlendMode::SourceOver,
        CompositeMode::DestOver => BlendMode::DestinationOver,
        CompositeMode::SrcIn => BlendMode::SourceIn,
        CompositeMode::DestIn => BlendMode::DestinationIn,
        CompositeMode::SrcOut => BlendMode::SourceOut,
        CompositeMode::DestOut => BlendMode::DestinationOut,
        CompositeMode::SrcAtop => BlendMode::SourceAtop,
        CompositeMode::DestAtop => BlendMode::DestinationAtop,
        CompositeMode::Xor => BlendMode::Xor,
        CompositeMode::Plus => BlendMode::Plus,
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::HslHue => BlendMode::Hue,
        CompositeMode::HslSaturation => BlendMode::Saturation,
        CompositeMode::HslColor => BlendMode::Color,
        CompositeMode::HslLuminosity => BlendMode::Luminosity,
        _ => BlendMode::SourceOver,
    }
}

/// Turns an outline into a path for tiny-skia.
struct Pen(PathBuilder);

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to(cx0, cy0, x, y);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.cubic_to(cx0, cy0, cx1, cy1, x, y);
    }

    fn close(&mut self) {
        self.0.close();
    }
}
