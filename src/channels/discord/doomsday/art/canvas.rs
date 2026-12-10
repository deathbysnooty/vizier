//! Shared ink, panel and type treatments for the Doomsday cards.

use std::sync::OnceLock;

use cosmic_text::{
    Attrs, AttrsList, Buffer, BufferLine, Color, Cursor, Family, FontSystem, LineEnding, Metrics, Motion, Shaping,
    Stretch, Style, SwashCache, Weight, Wrap,
};
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use parking_lot::MutexGuard;
use tiny_skia::{
    Color as SkColor, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap,
    PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, Transform,
};

use super::Person;
use crate::channels::discord::{
    awards,
    awards_card::{avatar_pixmap, blend_rect, fill_circle, paint, rrect},
};

pub(super) type Rgb = [u8; 3];
pub(super) const INK: Rgb = [7, 9, 17];
pub(super) const PAPER: Rgb = [255, 244, 214];
pub(super) const MUTED: Rgb = [194, 202, 222];

struct Face {
    family: &'static str,
    style: Style,
    stretch: Stretch,
    weight: Weight,
}

impl Face {
    fn pick(fs: &FontSystem, families: &[&'static str], weight: Weight, slant: bool) -> Option<Self> {
        for &family in families {
            let closest = fs
                .db()
                .faces()
                .filter(|face| face.families.iter().any(|(name, _)| name == family))
                .min_by_key(|face| {
                    let weight_gap = face.weight.0.abs_diff(weight.0);
                    let style_gap = if (face.style != Style::Normal) == slant { 0 } else { 135 };
                    weight_gap + style_gap
                });
            if let Some(face) = closest {
                return Some(Self {
                    family,
                    style: face.style,
                    stretch: face.stretch,
                    weight: face.weight,
                });
            }
        }
        None
    }

    fn generic() -> Self {
        Self {
            family: "",
            style: Style::Normal,
            stretch: Stretch::Normal,
            weight: Weight::BOLD,
        }
    }

    fn attrs(&self) -> Attrs<'_> {
        let family = if self.family.is_empty() {
            Family::SansSerif
        } else {
            Family::Name(self.family)
        };
        Attrs::new()
            .family(family)
            .weight(self.weight)
            .style(self.style)
            .stretch(self.stretch)
    }
}

struct Faces {
    body: Face,
    display: Face,
    cjk: Option<Face>,
}

pub(super) struct Canvas {
    pub(super) px: Pixmap,
    fonts: MutexGuard<'static, FontSystem>,
    cache: SwashCache,
    faces: &'static Faces,
}

#[derive(Clone, Copy)]
enum Anchor {
    Left,
    Middle,
    Right,
}

impl Anchor {
    fn left(self, x: f32, w: f32) -> f32 {
        match self {
            Self::Left => x,
            Self::Middle => x - w * 0.5,
            Self::Right => x - w,
        }
    }
}

impl Canvas {
    pub(super) fn new(w: u32, h: u32, accent: Rgb) -> Option<Self> {
        let mut px = Pixmap::new(w, h)?;
        let width = w as f32;
        let height = h as f32;
        let ground = mix([28, 36, 65], accent, 0.19);
        let area = Rect::from_xywh(0.0, 0.0, width, height)?;
        let shader = LinearGradient::new(
            Point::from_xy(width * 0.84, 0.0),
            Point::from_xy(width * 0.30, height),
            vec![
                GradientStop::new(0.0, rgba(ground, 255)),
                GradientStop::new(1.0, rgba(INK, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )?;
        px.fill_rect(
            area,
            &Paint {
                shader,
                ..Paint::default()
            },
            Transform::identity(),
            None,
        );
        dots(
            &mut px,
            21.0,
            20.0,
            width - 42.0,
            height - 40.0,
            mix(ground, accent, 0.23),
        );
        let fonts = awards::fonts().lock();
        if fonts.db().is_empty() {
            return None;
        }
        static FACES: OnceLock<Faces> = OnceLock::new();
        let faces = FACES.get_or_init(|| Faces {
            body: Face::pick(
                &fonts,
                &["Avenir Next", "Noto Sans", "DejaVu Sans", "Liberation Sans", "Arial"],
                Weight::BOLD,
                false,
            )
            .unwrap_or_else(Face::generic),
            display: Face::pick(
                &fonts,
                &[
                    "Avenir Next Condensed",
                    "Barlow Condensed",
                    "Arial Black",
                    "DejaVu Sans",
                    "Liberation Sans",
                ],
                Weight::BLACK,
                true,
            )
            .unwrap_or_else(Face::generic),
            cjk: Face::pick(
                &fonts,
                &[
                    "Noto Sans CJK JP",
                    "Noto Sans CJK SC",
                    "Arial Unicode MS",
                    "WenQuanYi Zen Hei",
                    "Hiragino Sans",
                ],
                Weight::BOLD,
                false,
            ),
        });
        Some(Self {
            px,
            fonts,
            cache: SwashCache::new(),
            faces,
        })
    }

    pub(super) fn finish(self) -> Option<Vec<u8>> {
        drop(self.fonts);
        // Every card starts opaque. Encode the canvas directly without a
        // premultiplication round trip or a second full-size pixel buffer.
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Sub)
            .write_image(
                self.px.data(),
                self.px.width(),
                self.px.height(),
                ExtendedColorType::Rgba8,
            )
            .ok()?;
        Some(png)
    }

    fn layout(&mut self, text: &str, size: f32, width: Option<f32>, display: bool) -> Buffer {
        let face = if display { &self.faces.display } else { &self.faces.body };
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * 1.24));
        buffer.set_wrap(
            &mut self.fonts,
            if width.is_some() { Wrap::WordOrGlyph } else { Wrap::None },
        );
        buffer.set_size(&mut self.fonts, width, None);
        let attrs = face.attrs();
        if let Some(cjk) = self.faces.cjk.as_ref().filter(|_| text.chars().any(is_han_or_kana)) {
            // Give these runs a face with CJK coverage before the shaper tries
            // weight-matched fallback faces. Mixed-script names keep their
            // regular shaping and their emoji.
            let mut runs = Vec::new();
            let mut start = 0;
            let mut east_asian = false;
            for (i, ch) in text.char_indices() {
                if matches!(ch as u32, 0xfe00..=0xfe0f | 0xe0100..=0xe01ef) {
                    continue;
                }
                let next = is_han_or_kana(ch);
                if next != east_asian {
                    if i > start {
                        runs.push((&text[start..i], if east_asian { cjk.attrs() } else { attrs }));
                    }
                    start = i;
                    east_asian = next;
                }
            }
            runs.push((&text[start..], if east_asian { cjk.attrs() } else { attrs }));
            buffer.set_rich_text(&mut self.fonts, runs, attrs, Shaping::Advanced);
        } else {
            buffer.set_text(&mut self.fonts, text, attrs, Shaping::Advanced);
        }
        buffer
    }

    fn render(&mut self, buffer: &Buffer, x: f32, baseline: f32, rgb: Rgb) {
        let line_y = buffer.layout_runs().next().map_or(0.0, |run| run.line_y);
        let ox = x.round() as i32;
        let oy = (baseline - line_y).round() as i32;
        buffer.draw(
            &mut self.fonts,
            &mut self.cache,
            Color::rgb(rgb[0], rgb[1], rgb[2]),
            |x, y, w, h, color| {
                blend_rect(&mut self.px, ox + x, oy + y, w, h, color);
            },
        );
    }

    fn fitted(&mut self, value: &str, width: f32, size: f32, lines: usize, display: bool) -> Buffer {
        // Bound shaping work for arbitrary caller text. The last cluster of a
        // byte-limited prefix is dropped before we add the ellipsis.
        let mut end = value.len().min(4096);
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        let clipped = end < value.len();
        let normalized = value[..end].split_whitespace().collect::<Vec<_>>().join(" ");
        let wrap = (lines > 1).then_some(width);
        let fits =
            |buf: &Buffer| buf.layout_runs().count() <= lines && buf.layout_runs().all(|run| run.line_w <= width);
        let mut size = size;
        if !clipped {
            let original = self.layout(&normalized, size, wrap, display);
            if fits(&original) {
                return original;
            }
            if lines == 1 {
                let measured = original.layout_runs().next().map_or(width, |run| run.line_w);
                size *= (width / measured.max(1.0)).clamp(if display { 0.72 } else { 0.84 }, 1.0);
                let smaller = self.layout(&normalized, size, None, display);
                if fits(&smaller) {
                    return smaller;
                }
            }
        }

        // Cosmic Text's cursor moves on Unicode grapheme boundaries, including
        // emoji sequences, combining marks and Indic conjuncts.
        let boundaries = self.boundaries(&normalized);
        let mut best = self.layout("…", size, wrap, display);
        let (mut lo, mut hi) = (1, boundaries.len().saturating_sub(usize::from(clipped)));
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let prefix = normalized[..boundaries[mid]].trim_end();
            let candidate = self.layout(&format!("{prefix}…"), size, wrap, display);
            if fits(&candidate) {
                lo = mid + 1;
                best = candidate;
            } else {
                hi = mid;
            }
        }
        best
    }

    fn boundaries(&mut self, value: &str) -> Vec<usize> {
        let mut buffer = Buffer::new_empty(Metrics::new(20.0, 24.0));
        buffer.lines.push(BufferLine::new(
            value,
            LineEnding::None,
            AttrsList::new(Attrs::new()),
            Shaping::Advanced,
        ));
        let mut cursor = Cursor::default();
        let mut ends = vec![0];
        while cursor.index < value.len() {
            let Some((next, _)) = buffer.cursor_motion(&mut self.fonts, cursor, None, Motion::Next) else {
                break;
            };
            if cursor.index >= next.index {
                break;
            }
            cursor = next;
            ends.push(cursor.index);
        }
        ends
    }

    fn label(&mut self, s: &str, at: (f32, f32), width: f32, size: f32, rgb: Rgb, anchor: Anchor) {
        let buffer = self.fitted(s, width, size, 1, false);
        let measured = buffer.layout_runs().next().map_or(0.0, |run| run.line_w);
        self.render(&buffer, anchor.left(at.0, measured), at.1, rgb);
    }

    pub(super) fn text(&mut self, s: &str, x: f32, baseline: f32, width: f32, size: f32, rgb: Rgb) {
        self.label(s, (x, baseline), width, size, rgb, Anchor::Left);
    }

    pub(super) fn center(&mut self, s: &str, x: f32, baseline: f32, width: f32, size: f32, rgb: Rgb) {
        self.label(s, (x, baseline), width, size, rgb, Anchor::Middle);
    }

    pub(super) fn right(&mut self, s: &str, x: f32, baseline: f32, width: f32, size: f32, rgb: Rgb) {
        self.label(s, (x, baseline), width, size, rgb, Anchor::Right);
    }

    fn headline(&mut self, s: &str, at: (f32, f32), width: f32, size: f32, accent: Rgb, anchor: Anchor) {
        let buffer = self.fitted(s, width, size, 1, true);
        let measured = buffer.layout_runs().next().map_or(0.0, |run| run.line_w);
        let x = anchor.left(at.0, measured);
        let y = at.1;
        let edge = (size / 22.0).clamp(2.4, 5.5);
        // A colored offset under the black keyline mimics a separate print plate.
        self.render(&buffer, x + edge * 1.95, y + edge * 1.50, accent);
        for (dx, dy) in [
            (-1.0, 0.0),
            (1.0, 0.0),
            (0.0, -1.0),
            (0.0, 1.0),
            (-0.7, -0.7),
            (-0.7, 0.7),
            (0.7, -0.7),
            (0.7, 0.7),
        ] {
            self.render(&buffer, x + dx * edge, y + dy * edge, INK);
        }
        self.render(&buffer, x, y, PAPER);
    }

    pub(super) fn title(&mut self, s: &str, x: f32, baseline: f32, width: f32, size: f32, accent: Rgb) {
        self.headline(s, (x, baseline), width, size, accent, Anchor::Left);
    }

    pub(super) fn title_center(&mut self, s: &str, x: f32, baseline: f32, width: f32, size: f32, accent: Rgb) {
        self.headline(s, (x, baseline), width, size, accent, Anchor::Middle);
    }

    pub(super) fn paragraph(
        &mut self,
        s: &str,
        (x, baseline): (f32, f32),
        width: f32,
        size: f32,
        lines: usize,
        rgb: Rgb,
    ) {
        let buffer = self.fitted(s, width, size, lines, false);
        self.render(&buffer, x, baseline, rgb);
    }

    pub(super) fn avatar(&mut self, person: &Person, cx: f32, cy: f32, r: f32, fallback: Rgb) {
        let accent = person.team.map_or(fallback, super::super::Team::rgb);
        let ring = (r * 0.12).clamp(3.0, 10.0);
        circle(&mut self.px, cx + 3.0, cy + 5.0, r + 5.0, INK);
        circle(&mut self.px, cx, cy, r + 3.0, INK);
        circle(&mut self.px, cx, cy, r, accent);
        circle(&mut self.px, cx, cy, r - ring, INK);
        let inner = r - ring - 3.0;
        if let Some(avatar) = avatar_pixmap(person.avatar.as_deref(), (inner * 2.0).round() as u32, false) {
            self.px.draw_pixmap(
                (cx - inner).round() as i32,
                (cy - inner).round() as i32,
                avatar.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        } else {
            circle(&mut self.px, cx, cy, inner, mix(INK, accent, 0.25));
            let tint = mix(PAPER, accent, 0.28);
            // The circle keeps the fallback legible even at the smallest size.
            circle(&mut self.px, cx, cy - inner * 0.24, inner * 0.31, tint);
            if let Some(shoulders) = rrect(
                cx - inner * 0.60,
                cy + inner * 0.14,
                inner * 1.20,
                inner * 0.53,
                inner * 0.25,
            ) {
                self.px.fill_path(
                    &shoulders,
                    &paint(tint, 255),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
    }
}

fn is_han_or_kana(ch: char) -> bool {
    matches!(ch as u32,
        0x2e80..=0x2fff | 0x3000..=0x30ff | 0x31c0..=0x31ef | 0x3400..=0x4dbf | 0x4e00..=0x9fff
        | 0xf900..=0xfaff | 0xff65..=0xff9f | 0x1aff0..=0x1b16f | 0x20000..=0x323af)
}

pub(super) fn score_label(score: i64) -> String {
    // Indian digit grouping, including negative totals.
    let digits = score.unsigned_abs().to_string();
    let mut label = String::with_capacity(digits.len() + 8);
    if score < 0 {
        label.push('-');
    }
    for (index, digit) in digits.bytes().enumerate() {
        let remaining = digits.len() - index;
        if index > 0 && remaining >= 3 && (remaining - 3).is_multiple_of(2) {
            label.push(',');
        }
        label.push(char::from(digit));
    }
    label
}

fn rgba([r, g, b]: Rgb, alpha: u8) -> SkColor {
    SkColor::from_rgba8(r, g, b, alpha)
}

pub(super) fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| (a[i] as f32 * (1.0 - t) + b[i] as f32 * t).round() as u8)
}

fn trace(points: &[(f32, f32)]) -> Option<PathBuilder> {
    let (&(x, y), rest) = points.split_first()?;
    let mut path = PathBuilder::new();
    path.move_to(x, y);
    for &(x, y) in rest {
        path.line_to(x, y);
    }
    Some(path)
}

pub(super) fn poly(px: &mut Pixmap, points: &[(f32, f32)], rgb: Rgb, edge: f32) {
    let Some(mut builder) = trace(points) else { return };
    builder.close();
    if let Some(path) = builder.finish() {
        px.fill_path(&path, &paint(rgb, 255), FillRule::Winding, Transform::identity(), None);
        if edge > 0.0 {
            let stroke = Stroke {
                width: edge,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            px.stroke_path(&path, &paint(INK, 255), &stroke, Transform::identity(), None);
        }
    }
}

pub(super) fn line(px: &mut Pixmap, points: &[(f32, f32)], rgb: Rgb, width: f32) {
    if let Some(path) = trace(points).and_then(PathBuilder::finish) {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        px.stroke_path(&path, &paint(rgb, 255), &stroke, Transform::identity(), None);
    }
}

pub(super) fn rect(px: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
    if let Some(area) = Rect::from_xywh(x, y, w, h) {
        px.fill_rect(area, &paint(rgb, 255), Transform::identity(), None);
    }
}

pub(super) fn circle(px: &mut Pixmap, x: f32, y: f32, r: f32, rgb: Rgb) {
    fill_circle(px, x, y, r, rgb);
}

pub(super) fn glow(px: &mut Pixmap, x: f32, y: f32, r: f32, rgb: Rgb, alpha: u8) {
    let centre = Point::from_xy(x, y);
    let Some(shader) = RadialGradient::new(
        centre,
        centre,
        r,
        vec![
            GradientStop::new(0.0, rgba(rgb, alpha)),
            GradientStop::new(0.42, rgba(rgb, alpha / 2)),
            GradientStop::new(1.0, rgba(rgb, 0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return;
    };
    if let Some(area) = Rect::from_xywh(x - r, y - r, r * 2.0, r * 2.0) {
        px.fill_rect(
            area,
            &Paint {
                shader,
                ..Paint::default()
            },
            Transform::identity(),
            None,
        );
    }
}

pub(super) fn burst(px: &mut Pixmap, x: f32, y: f32, rx: f32, ry: f32, rgb: Rgb) {
    const TEETH: usize = 32;
    let points: [(f32, f32); TEETH] = std::array::from_fn(|i| {
        let angle = i as f32 * std::f32::consts::TAU / TEETH as f32;
        let radial = if i % 2 == 0 {
            0.91 + (i % 5) as f32 * 0.035
        } else {
            0.70
        };
        (x + rx * angle.cos() * radial, y + ry * angle.sin() * radial)
    });
    let shadow: [(f32, f32); TEETH] = points.map(|(x, y)| (x + 7.0, y + 9.0));
    poly(px, &shadow, INK, 7.0);
    poly(px, &points, rgb, 6.0);
}

pub(super) fn panel(px: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
    let shape = [
        (x, y),
        (x + w - 21.0, y),
        (x + w, y + 21.0),
        (x + w, y + h),
        (x + 21.0, y + h),
        (x, y + h - 21.0),
    ];
    poly(px, &shape.map(|(x, y)| (x + 5.0, y + 7.0)), INK, 4.0);
    poly(px, &shape, rgb, 5.0);
}

pub(super) fn dots(px: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
    let mut pattern = PathBuilder::new();
    let pitch = 16.0;
    for row in 0..(h / pitch) as usize {
        for col in 0..(w / pitch) as usize {
            let cx = x + col as f32 * pitch + (row % 2) as f32 * (pitch / 2.0);
            let cy = y + row as f32 * pitch;
            let r = 1.35 + 1.50 * (1.0 - (cy - y) / h) * (0.4 + 0.6 * (cx - x) / w);
            if let Some(dot) = PathBuilder::from_circle(cx, cy, r) {
                pattern.push_path(&dot);
            }
        }
    }
    if let Some(path) = pattern.finish() {
        px.fill_path(&path, &paint(rgb, 83), FillRule::Winding, Transform::identity(), None);
    }
}

pub(super) fn speed_lines(px: &mut Pixmap, origin: (f32, f32), rgb: Rgb) {
    let reach = px.width().max(px.height()) as f32 * 1.4;
    for i in 0..30 {
        let angle = i as f32 * std::f32::consts::TAU / 30.0 + 0.11 * (i % 3) as f32;
        let (sin, cos) = angle.sin_cos();
        let length = (0.30 + 0.075 * (i % 5) as f32) * reach;
        let tip = (origin.0 + cos * length, origin.1 + sin * length);
        let end = (origin.0 + cos * reach, origin.1 + sin * reach);
        let wedge = 3.5 + (i % 6) as f32 * 2.2;
        poly(
            px,
            &[
                tip,
                (end.0 - sin * wedge, end.1 + cos * wedge),
                (end.0 + sin * wedge, end.1 - cos * wedge),
            ],
            rgb,
            0.0,
        );
    }
}

pub(super) fn frame(px: &mut Pixmap, accent: Rgb) {
    let w = px.width() as f32;
    let h = px.height() as f32;
    for (x, y, width, height) in [
        (0.0, 0.0, w, 17.0),
        (0.0, h - 17.0, w, 17.0),
        (0.0, 17.0, 17.0, h - 34.0),
        (w - 17.0, 17.0, 17.0, h - 34.0),
    ] {
        rect(px, x, y, width, height, INK);
    }
    rect(px, 17.0, 17.0, w - 34.0, 3.0, mix(MUTED, accent, 0.50));
    rect(px, 17.0, h - 20.0, w - 34.0, 3.0, mix(MUTED, accent, 0.50));
    rect(px, 17.0, 20.0, 3.0, h - 40.0, mix(MUTED, accent, 0.50));
    rect(px, w - 20.0, 20.0, 3.0, h - 40.0, mix(MUTED, accent, 0.50));
    rect(px, 17.0, 17.0, 92.0, 7.0, accent);
    rect(px, w - 109.0, h - 24.0, 92.0, 7.0, accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_fit_keeps_whole_graphemes() {
        let mut card = Canvas::new(320, 180, PAPER).expect("font system");
        let name = "मीरा 🧑🏽‍🚀 ".repeat(12);
        let buffer = card.fitted(&name, 235.0, 42.0, 2, false);
        let rendered = buffer.lines[0].text();
        let prefix = rendered.strip_suffix('…').expect("truncated name");
        let boundaries = card.boundaries(&name);
        assert!(prefix.starts_with("मीरा"));
        assert!(name.starts_with(prefix));
        assert!(boundaries.contains(&prefix.len()));
        assert!(buffer.layout_runs().count() <= 2);
        assert!(buffer.layout_runs().all(|run| run.line_w <= 235.0));
    }

    #[test]
    fn cjk_face_paints_han_and_kana_when_installed() {
        let mut card = Canvas::new(320, 180, PAPER).expect("font system");
        if card.faces.cjk.is_none() {
            return;
        }
        let word = "夜空の冒険者";
        let buffer = card.layout(word, 40.0, None, false);
        let run = buffer.layout_runs().next().expect("shaped text");
        for ch in word.char_indices().map(|(index, _)| index) {
            assert!(run.glyphs.iter().any(|glyph| {
                if glyph.start != ch {
                    return false;
                }
                let key = glyph.physical((0.0, 0.0), 1.0).cache_key;
                card.cache
                    .get_image(&mut card.fonts, key)
                    .as_ref()
                    .is_some_and(|image| image.data.iter().any(|byte| *byte != 0))
            }));
        }
    }

    #[test]
    fn event_score_uses_indian_digit_groups() {
        assert_eq!(score_label(12_345_678), "1,23,45,678");
        assert_eq!(score_label(i64::MIN), "-92,23,37,20,36,85,47,75,808");
    }
}
