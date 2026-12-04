//! The panel: above, the letters typed and which way the input method
//! is; below, the words librime offers, side by side or one below the
//! other, with arrows to turn the page. Also the notice that the input
//! method switched between Chinese and letters, or to another schema.
//!
//! It is drawn into a picture larger than itself by its shadow, which
//! the compositor puts below the cursor of the text field. With the
//! picture comes where the panel is in it and what may be clicked, in
//! the logical pixels the pointer is told of.

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};
use tiny_skia::{
    LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform,
};

use crate::colr::{self, Pictures};
use crate::config::{Colors, Layout, Skin};
use crate::rime::{Context, Status};

/// What a click on the panel does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Takes a word of the page shown.
    Candidate(usize),
    Previous,
    Next,
}

/// What the panel shows.
pub enum View<'a> {
    Menu {
        context: &'a Context,
        status: &'a Status,
        /// How many pages there are, as far as was counted, and whether
        /// there are more than that.
        pages: Option<(usize, bool)>,
        hover: Option<Target>,
    },
    Notice(&'a Status),
}

pub struct Drawn {
    pub pixmap: Pixmap,
    /// The panel without its shadow, which the pointer is only over
    /// where it is over the panel.
    pub panel: Rect,
    pub targets: Vec<(Rect, Target)>,
}

/// The size of the words the sizes below are for; with another, they
/// grow or shrink with it.
const BASE_FONT: f32 = 17.0;
/// Sizes in logical pixels: around the inside of the panel, around a
/// word, and the width of an arrow.
const PAD: f32 = 8.0;
const ITEM_X: f32 = 10.0;
const ITEM_Y: f32 = 6.0;
const ARROW: f32 = 26.0;
/// Text that matters less, and the letters typed, as parts of the size
/// of the words.
const SMALL: f32 = 0.68;
const CODE: f32 = 0.86;
/// How tall a line is, as a part of the size of its text.
const LINE: f32 = 1.35;

/// Chinese or letters, in a character.
pub fn mode_label(status: &Status) -> &'static str {
    if status.ascii { "英" } else { "中" }
}

/// A line of text laid out, with its size.
struct Text {
    buffer: Buffer,
    width: f32,
    height: f32,
}

/// Lays out spans of text on one line, each in its font, size and
/// colour.
fn shape(fonts: &mut FontSystem, spans: &[(&str, &str, f32, Color)]) -> Text {
    let biggest = spans.iter().map(|span| span.2).fold(1.0, f32::max);
    let mut buffer = Buffer::new(fonts, Metrics::new(biggest, biggest * LINE));
    buffer.set_size(None, None);
    let attrs = spans.iter().map(|&(text, font, size, color)| {
        let family = match font {
            "sans-serif" => Family::SansSerif,
            "serif" => Family::Serif,
            "monospace" => Family::Monospace,
            name => Family::Name(name),
        };
        let metrics = Metrics::new(size, size * LINE);
        (
            text,
            Attrs::new().family(family).color(color).metrics(metrics),
        )
    });
    buffer.set_rich_text(attrs, &Attrs::new(), Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, false);
    let runs = buffer.layout_runs();
    let (width, height) = runs.fold((0.0f32, 0.0f32), |(w, h), run| {
        (w.max(run.line_w), h + run.line_height)
    });
    Text {
        buffer,
        width: width.ceil(),
        height: height.ceil(),
    }
}

/// A logical pixel of spacing, in pixels of the picture: the scale, and
/// how much larger or smaller the words are than [`BASE_FONT`].
fn unit(skin: &Skin, s: f32) -> f32 {
    s * skin.font_size / BASE_FONT
}

fn with_alpha(color: Color, alpha: u8) -> Color {
    let alpha = (color.a() as u16 * alpha as u16 / 255) as u8;
    Color::rgba(color.r(), color.g(), color.b(), alpha)
}

pub struct Panel {
    fonts: FontSystem,
    glyphs: SwashCache,
    pictures: Pictures,
    layout: Layout,
    skin: Skin,
}

impl Panel {
    pub fn new(layout: Layout, skin: Skin) -> Panel {
        Panel {
            fonts: colr::font_system(),
            glyphs: SwashCache::new(),
            pictures: Pictures::default(),
            layout,
            skin,
        }
    }

    /// Has the panel go another way, or in another skin, from now on.
    pub fn restyle(&mut self, layout: Layout, skin: Skin) {
        self.layout = layout;
        self.skin = skin;
    }

    /// The panel for a view, at a scale; `None` when there is nothing to
    /// show.
    pub fn draw(&mut self, view: &View, colors: &Colors, scale: u32) -> Option<Drawn> {
        let s = scale as f32;
        let canvas = match view {
            View::Menu {
                context,
                status,
                pages,
                hover,
            } => {
                if context.candidates.is_empty() {
                    return None;
                }
                self.menu(context, status, *pages, *hover, colors, s)
            }
            View::Notice(status) => self.notice(status, colors, s),
        };
        let text = (&mut self.fonts, &mut self.glyphs, &mut self.pictures);
        canvas.finish(text, &self.skin, colors, s)
    }

    fn menu(
        &mut self,
        context: &Context,
        status: &Status,
        pages: Option<(usize, bool)>,
        hover: Option<Target>,
        colors: &Colors,
        s: f32,
    ) -> Canvas {
        let skin = &self.skin;
        let fonts = &mut self.fonts;
        let size = skin.font_size * s;
        let u = unit(skin, s);
        let (dim, accent) = (colors.dim.0, colors.accent.0);
        let (pad, item_x, item_y, arrow) = (PAD * u, ITEM_X * u, ITEM_Y * u, ARROW * u);
        let mut canvas = Canvas::default();

        let code = shape(
            fonts,
            &[(&context.preedit, &skin.code_font, size * CODE, accent)],
        );
        let header = code.height.max(size * SMALL * LINE) + 2.0 * item_y;
        let line = size * LINE + 2.0 * item_y;
        // Below the header, its rule, and a little room.
        let first = pad + header + 4.0 * u;

        let page_back = context.page > 0;
        let page_on = !context.last_page;
        // Each word with the colour it is in, and that of what is less.
        let items = context
            .candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                let (word, small) = match index == context.highlighted {
                    true => (colors.accent_text.0, with_alpha(colors.accent_text.0, 0xb0)),
                    false => (colors.text.0, dim),
                };
                (index, word, small, candidate)
            });

        let (width, height) = match self.layout {
            Layout::Horizontal => {
                let mut x = pad;
                for (index, word, small, candidate) in items {
                    let comment = match candidate.comment.is_empty() {
                        true => String::new(),
                        false => format!(" {}", candidate.comment),
                    };
                    let spans = [
                        (
                            &*format!("{} ", candidate.label),
                            &*skin.font,
                            size * SMALL,
                            small,
                        ),
                        (&*candidate.text, &*skin.font, size, word),
                        (&*comment, &*skin.font, size * SMALL, small),
                    ];
                    let label = shape(fonts, &spans);
                    let Some(rect) = Rect::from_xywh(x, first, label.width + 2.0 * item_x, line)
                    else {
                        continue;
                    };
                    let target = Target::Candidate(index);
                    canvas.item(rect, index == context.highlighted, hover == Some(target));
                    canvas.text(label, x + item_x, first + (line - size * LINE) / 2.0);
                    canvas.targets.push((rect, target));
                    x = rect.right();
                }
                x += 4.0 * u;
                canvas
                    .lines
                    .push((x, first + line * 0.25, x, first + line * 0.75));
                x += 4.0 * u;
                for (target, on) in [(Target::Previous, page_back), (Target::Next, page_on)] {
                    if let Some(rect) = Rect::from_xywh(x, first, arrow, line) {
                        canvas.arrow(rect, target, on, hover == Some(target), false);
                    }
                    x += arrow;
                }
                // Which way the input method is, across from the code.
                let mode = format!("{} · {}", mode_label(status), status.schema_name);
                let mode = shape(fonts, &[(&mode, &skin.font, size * SMALL, dim)]);
                let header_width = 2.0 * item_x + code.width + 3.0 * item_x + mode.width;
                let width = (x + pad).max(2.0 * pad + header_width);
                let mode_x = width - pad - item_x - mode.width;
                canvas.text(mode, mode_x, pad + (header - size * SMALL * LINE) / 2.0);
                (width, first + line + pad)
            }
            Layout::Vertical => {
                let rows: Vec<_> = items
                    .map(|(index, word, small, candidate)| {
                        let label = shape(
                            fonts,
                            &[(&candidate.label, &skin.font, size * SMALL, small)],
                        );
                        let text = shape(fonts, &[(&candidate.text, &skin.font, size, word)]);
                        let comment = shape(
                            fonts,
                            &[(&candidate.comment, &skin.font, size * SMALL, small)],
                        );
                        (index, label, text, comment)
                    })
                    .collect();
                // The words line up after the widest label.
                let labels = rows.iter().map(|row| row.1.width).fold(0.0, f32::max);
                let widest = rows.iter().map(|(_, _, text, comment)| {
                    let comment = match comment.width > 0.0 {
                        true => 3.0 * item_x + comment.width,
                        false => 0.0,
                    };
                    labels + item_x + text.width + comment
                });
                let (count, more) = pages.unwrap_or((0, true));
                let more = if more { "+" } else { "" };
                let pages = format!("{}/{}{more}", context.page + 1, count.max(context.page + 1));
                let pages = shape(fonts, &[(&pages, &skin.font, size * SMALL, dim)]);
                let header_width = code.width + 3.0 * item_x + pages.width + 2.0 * arrow;
                let inner = widest.fold(header_width, f32::max).max(180.0 * u);
                let width = (inner + 2.0 * pad + 2.0 * item_x).ceil();
                let mut y = first;
                let row = line + 2.0 * u;
                for (index, label, text, comment) in rows {
                    let Some(rect) = Rect::from_xywh(pad, y, width - 2.0 * pad, row) else {
                        continue;
                    };
                    let target = Target::Candidate(index);
                    canvas.item(rect, index == context.highlighted, hover == Some(target));
                    let middle = |text: &Text| y + (row - text.height) / 2.0;
                    let (label_y, text_y, comment_y) =
                        (middle(&label), middle(&text), middle(&comment));
                    let comment_x = rect.right() - item_x - comment.width;
                    canvas.text(label, pad + item_x, label_y);
                    canvas.text(text, pad + item_x + labels + item_x, text_y);
                    canvas.text(comment, comment_x, comment_y);
                    canvas.targets.push((rect, target));
                    y += row;
                }
                // The page, and the arrows that turn it, across from the
                // code.
                let mut x = width - pad - 2.0 * arrow;
                let pages_x = x - pages.width - 4.0 * u;
                canvas.text(pages, pages_x, pad + (header - size * SMALL * LINE) / 2.0);
                for (target, on) in [(Target::Previous, page_back), (Target::Next, page_on)] {
                    if let Some(rect) = Rect::from_xywh(x, pad, arrow, header) {
                        canvas.arrow(rect, target, on, hover == Some(target), true);
                    }
                    x += arrow;
                }
                (width, y + pad)
            }
        };
        canvas.text(
            code,
            pad + item_x,
            pad + (header - size * CODE * LINE) / 2.0,
        );
        canvas.rule = Some((
            pad + item_x / 2.0,
            pad + header + s,
            width - pad - item_x / 2.0,
        ));
        canvas.size = (width.ceil(), height.ceil());
        canvas
    }

    /// The notice that the input method switched: the mode, large, and
    /// the schema.
    fn notice(&mut self, status: &Status, colors: &Colors, s: f32) -> Canvas {
        let skin = &self.skin;
        let size = skin.font_size * s;
        let spans = [
            (mode_label(status), &*skin.font, size * 1.1, colors.accent.0),
            ("  ", &*skin.font, size * SMALL, colors.dim.0),
            (
                &*status.schema_name,
                &*skin.font,
                size * SMALL,
                colors.dim.0,
            ),
        ];
        let text = shape(&mut self.fonts, &spans);
        let u = unit(skin, s);
        let (x, y) = (14.0 * u, 6.0 * u);
        let mut canvas = Canvas {
            size: (
                (text.width + 2.0 * x).ceil(),
                (text.height + 2.0 * y).ceil(),
            ),
            ..Canvas::default()
        };
        canvas.text(text, x, y);
        canvas
    }
}

/// What a panel is made of, in pixels of the picture, laid out before it
/// is drawn: the panel is only as large as what is in it.
#[derive(Default)]
struct Canvas {
    size: (f32, f32),
    /// Text, and where it goes.
    texts: Vec<(Text, f32, f32)>,
    /// What is shown behind a word or an arrow: chosen, or under the
    /// pointer.
    items: Vec<(Rect, bool)>,
    /// Arrows: which way, and whether there is a page that way.
    arrows: Vec<(Rect, Target, bool, bool)>,
    /// The rule under the header, from one x to another at a y; and
    /// other lines, from a point to a point.
    rule: Option<(f32, f32, f32)>,
    lines: Vec<(f32, f32, f32, f32)>,
    targets: Vec<(Rect, Target)>,
}

impl Canvas {
    fn text(&mut self, text: Text, x: f32, y: f32) {
        self.texts.push((text, x.round(), y.round()));
    }

    fn item(&mut self, rect: Rect, chosen: bool, hover: bool) {
        if chosen || hover {
            self.items.push((rect, chosen));
        }
    }

    /// An arrow that turns the page: back or on, upward and downward
    /// when the words go downward. One with no page that way is faint,
    /// and cannot be clicked.
    fn arrow(&mut self, rect: Rect, target: Target, on: bool, hover: bool, upright: bool) {
        self.arrows.push((rect, target, on, upright));
        if on {
            if hover {
                self.items.push((rect, false));
            }
            self.targets.push((rect, target));
        }
    }

    /// Draws it all, the panel moved in by its shadow.
    fn finish(
        self,
        (fonts, glyphs, pictures): (&mut FontSystem, &mut SwashCache, &mut Pictures),
        skin: &Skin,
        colors: &Colors,
        s: f32,
    ) -> Option<Drawn> {
        let margin = (skin.shadow.max(0.0) * s).ceil();
        let (w, h) = self.size;
        let mut pixmap = Pixmap::new((w + 2.0 * margin) as u32, (h + 2.0 * margin) as u32)?;
        let at = Transform::from_translate(margin, margin);
        let radius = skin.radius * s;

        // The shadow is the panel's shape grown outward again and again,
        // each faint, so that it is darkest close to the panel; it falls
        // a little below it.
        let steps = 8;
        for step in (1..=steps).rev() {
            let spread = margin * step as f32 / steps as f32;
            let color = with_alpha(colors.shadow.0, (255 / steps) as u8);
            let (x, y) = (-spread, -spread + margin / 4.0);
            let shape = (x, y, w + 2.0 * spread, h + 2.0 * spread, radius + spread);
            fill_rounded(&mut pixmap, at, shape, color);
        }
        fill_rounded(&mut pixmap, at, (0.0, 0.0, w, h, radius), colors.border.0);
        let inner = (s, s, w - 2.0 * s, h - 2.0 * s, (radius - s).max(0.0));
        fill_rounded(&mut pixmap, at, inner, colors.background.0);

        let item_radius = skin.item_radius * s;
        for (rect, chosen) in &self.items {
            let color = match chosen {
                true => colors.accent.0,
                false => with_alpha(colors.accent.0, 0x22),
            };
            let shape = (rect.x(), rect.y(), rect.width(), rect.height(), item_radius);
            fill_rounded(&mut pixmap, at, shape, color);
        }
        let rule = self.rule.map(|(from, y, to)| (from, y, to, y));
        for (x0, y0, x1, y1) in self.lines.into_iter().chain(rule) {
            if let Some(rect) = Rect::from_ltrb(x0, y0, x1.max(x0 + s), y1.max(y0 + s)) {
                pixmap.fill_rect(rect, &paint(colors.separator.0), at, None);
            }
        }
        for (rect, target, on, upright) in &self.arrows {
            let color = match on {
                true => colors.dim.0,
                false => with_alpha(colors.dim.0, 0x50),
            };
            let next = *target == Target::Next;
            chevron(&mut pixmap, at, *rect, next, *upright, color, unit(skin, s));
        }
        for (text, x, y) in self.texts {
            let at = (x.trunc() + margin, y.trunc() + margin);
            for run in text.buffer.layout_runs() {
                for glyph in run.glyphs {
                    let color = glyph.color_opt.unwrap_or(colors.text.0);
                    let glyph = glyph.physical((at.0, at.1 + run.line_y), 1.0);
                    let key = glyph.cache_key;
                    if let Some(picture) = pictures.get(fonts, key, color) {
                        let (x, y) = (glyph.x + picture.left, glyph.y - picture.top);
                        let picture = picture.pixmap.as_ref();
                        let plain = PixmapPaint::default();
                        pixmap.draw_pixmap(x, y, picture, &plain, Transform::identity(), None);
                        continue;
                    }
                    glyphs.with_pixels(fonts, key, color, |gx, gy, color| {
                        let (x, y) = (glyph.x + gx, glyph.y + gy);
                        if let Some(rect) = Rect::from_xywh(x as f32, y as f32, 1.0, 1.0) {
                            pixmap.fill_rect(rect, &paint(color), Transform::identity(), None);
                        }
                    });
                }
            }
        }

        // The pointer is told of logical pixels, from the corner of the
        // picture.
        let logical = |rect: Rect| {
            let (x, y) = ((rect.x() + margin) / s, (rect.y() + margin) / s);
            Rect::from_xywh(x, y, rect.width() / s, rect.height() / s)
        };
        let targets = self.targets.into_iter();
        let targets = targets.filter_map(|(rect, target)| Some((logical(rect)?, target)));
        Some(Drawn {
            panel: logical(Rect::from_xywh(0.0, 0.0, w, h)?)?,
            targets: targets.collect(),
            pixmap,
        })
    }
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    let [r, g, b, a] = color.as_rgba();
    paint.set_color_rgba8(r, g, b, a);
    paint
}

/// Fills a rectangle with rounded corners: x, y, width, height, radius.
fn fill_rounded(
    pixmap: &mut Pixmap,
    at: Transform,
    (x, y, w, h, r): (f32, f32, f32, f32, f32),
    color: Color,
) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    // How far along the edge the control points of a quarter circle
    // drawn as a cubic curve lie.
    let k = r * 0.5523;
    let (right, bottom) = (x + w, y + h);
    let mut path = PathBuilder::new();
    path.move_to(x + r, y);
    path.line_to(right - r, y);
    path.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    path.line_to(right, bottom - r);
    path.cubic_to(
        right,
        bottom - r + k,
        right - r + k,
        bottom,
        right - r,
        bottom,
    );
    path.line_to(x + r, bottom);
    path.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    path.line_to(x, y + r);
    path.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    path.close();
    if let Some(path) = path.finish() {
        pixmap.fill_path(&path, &paint(color), tiny_skia::FillRule::Winding, at, None);
    }
}

/// A chevron in the middle of a rectangle, pointing on or back: right
/// or left, or down or up when `upright`; `s` is a logical pixel of
/// spacing.
fn chevron(
    pixmap: &mut Pixmap,
    at: Transform,
    rect: Rect,
    on: bool,
    upright: bool,
    color: Color,
    s: f32,
) {
    let (cx, cy) = (
        rect.x() + rect.width() / 2.0,
        rect.y() + rect.height() / 2.0,
    );
    let (long, short) = (4.0 * s, 2.0 * s);
    let sign = if on { 1.0 } else { -1.0 };
    let points = match upright {
        false => [
            (cx - short * sign, cy - long),
            (cx + short * sign, cy),
            (cx - short * sign, cy + long),
        ],
        true => [
            (cx - long, cy - short * sign),
            (cx, cy + short * sign),
            (cx + long, cy - short * sign),
        ],
    };
    let mut path = PathBuilder::new();
    path.move_to(points[0].0, points[0].1);
    path.line_to(points[1].0, points[1].1);
    path.line_to(points[2].0, points[2].1);
    let Some(path) = path.finish() else {
        return;
    };
    let stroke = Stroke {
        width: 1.5 * s,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint(color), &stroke, at, None);
}
