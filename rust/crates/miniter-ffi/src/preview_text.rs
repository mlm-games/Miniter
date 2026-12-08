//! Text shaping for preview overlays.
//!
//! The exporter rasterizes glyphs with fontdue; the preview needs the same
//! shaping (kerning, ligatures, marks, bidi, font fallback, the project's own
//! font files) without rasterizing into a frame. This shapes through the host
//! text stack (`repose_text`: parley + skrifa) and hands the host a stream of
//! outline commands it can draw itself, in its own units: y-down, px, with the
//! origin at the first line's baseline start.
//!
//! Wire format, all little-endian:
//! `[min_x f32][min_y f32][max_x f32][max_y f32][command_count u32]`
//! then per command: `[tag u8][f32 x][f32 y]` and, for a cubic, two more points.

use repose_text::{Command, FontSynthesis, ShapeOptions, TextDirection};

pub const TAG_CLOSE: u8 = 0;
pub const TAG_MOVE: u8 = 1;
pub const TAG_LINE: u8 = 2;
pub const TAG_QUAD: u8 = 3;
pub const TAG_CUBIC: u8 = 4;

/// Vertical metrics are read at this em size so the em values carry no rounding.
const METRIC_PX: f32 = 1000.0;

const WEIGHT_BOLD: u16 = 700;
const WEIGHT_REGULAR: u16 = 400;

/// Horizontal alignment of each line within the text block, as the panel sends it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewTextAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl PreviewTextAlign {
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Center,
            2 => Self::Right,
            _ => Self::Left,
        }
    }
}

static FONT_SERIAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Register raw font bytes under a unique family alias so shaping can address
/// them. The serial keeps two registrations apart even when the font's own name
/// repeats, and the host replaces a previous face under the same alias rather
/// than leaving the old one registered.
pub fn register_font(bytes: &[u8]) -> Option<String> {
    let name = repose_text::font_family_name(bytes)?;
    let serial = FONT_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let alias = format!("miniter-preview:{serial}:{name}");
    if repose_text::register_font_as(bytes, &alias) {
        Some(alias)
    } else {
        None
    }
}

/// Line advance in px: the face's own ascent + descent (the host does not expose
/// the line gap), so lines stack at the font's natural height.
fn line_height_px(family: Option<&str>, weight: u16, size: f32) -> f32 {
    let (ascent, descent) = repose_text::primary_font_vertical_metrics(family, weight, METRIC_PX);
    let em = (ascent + descent) / METRIC_PX;
    if em.is_finite() && em > 0.0 {
        em * size
    } else {
        size
    }
}

/// Shape `text` at `size` px per em into one outline-command stream.
pub fn shape_text(
    text: &str,
    family: Option<&str>,
    size: f32,
    bold: bool,
    italic: bool,
    align: PreviewTextAlign,
) -> Vec<u8> {
    shape_text_tracked(text, family, size, bold, italic, align, 0.0, 0.0)
}

/// [`shape_text`] with extra letter and line spacing, in px.
pub fn shape_text_tracked(
    text: &str,
    family: Option<&str>,
    size: f32,
    bold: bool,
    italic: bool,
    align: PreviewTextAlign,
    tracking: f32,
    leading: f32,
) -> Vec<u8> {
    let mut out = Vec::new();
    if !size.is_finite() || size <= 0.0 || text.is_empty() {
        return out;
    }

    let weight = if bold { WEIGHT_BOLD } else { WEIGHT_REGULAR };
    let font_style: u8 = if italic { 2 } else { 0 };
    let family = family.filter(|name| !name.is_empty());
    let line_height = line_height_px(family, weight, size);
    let tracking = tracking.max(0.0);

    let mut commands: Vec<(u8, [f32; 2], [f32; 2], [f32; 2])> = Vec::new();
    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    let mut track = |point: [f32; 2]| {
        min_x = min_x.min(point[0]);
        min_y = min_y.min(point[1]);
        max_x = max_x.max(point[0]);
        max_y = max_y.max(point[1]);
    };

    for (index, line) in text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .enumerate()
    {
        let options = ShapeOptions {
            font_family: family,
            font_weight: weight,
            font_style,
            letter_spacing: tracking,
            font_variation_settings: None,
            text_direction: TextDirection::Auto,
            font_synthesis: FontSynthesis::All,
        };
        let shaped = repose_text::shape_text_with_options_vector(line, size, 0.0, options);
        let Ok(shaped) = shaped else { continue };
        let glyphs = &shaped.glyphs;
        if glyphs.is_empty() {
            continue;
        }
        // The host adds tracking after the last glyph too; drop the trailing one.
        let width: f32 = glyphs.iter().map(|glyph| glyph.advance).sum::<f32>() - tracking;
        let origin = match align {
            PreviewTextAlign::Left => 0.0,
            PreviewTextAlign::Center => -width / 2.0,
            PreviewTextAlign::Right => -width,
        };
        let baseline = index as f32 * (line_height + leading);
        for glyph in glyphs.iter() {
            let Some(outline) = repose_text::extract_outline_commands_shared(&glyph.cache_key) else {
                continue;
            };
            let pen_x = origin + glyph.x;
            for command in outline.iter() {
                let (tag, points) = command_points(command);
                // Outlines arrive in em units (drawn at Size 1.0): scale by
                // the em size and translate by the pen position, or the host
                // draws every glyph at ~1px on the origin and text vanishes.
                // Italic shear is applied here because outline extraction
                // does not apply the layout synthesis skew.
                let shear = if italic { 0.21 } else { 0.0 };
                let scaled = |point: [f32; 2]| {
                    [
                        pen_x + point[0] * size + point[1] * size * shear,
                        baseline - point[1] * size,
                    ]
                };
                let points = [scaled(points[0]), scaled(points[1]), scaled(points[2])];
                for point in points.iter() {
                    track(*point);
                }
                commands.push((tag, points[0], points[1], points[2]));
            }
        }
    }

    if commands.is_empty() {
        return out;
    }

    out.extend_from_slice(&min_x.to_le_bytes());
    out.extend_from_slice(&min_y.to_le_bytes());
    out.extend_from_slice(&max_x.to_le_bytes());
    out.extend_from_slice(&max_y.to_le_bytes());
    out.extend_from_slice(&(commands.len() as u32).to_le_bytes());
    for (tag, a, b, c) in commands {
        out.push(tag);
        out.extend_from_slice(&a[0].to_le_bytes());
        out.extend_from_slice(&a[1].to_le_bytes());
        out.extend_from_slice(&b[0].to_le_bytes());
        out.extend_from_slice(&b[1].to_le_bytes());
        out.extend_from_slice(&c[0].to_le_bytes());
        out.extend_from_slice(&c[1].to_le_bytes());
    }
    out
}

/// Outline commands are in em units, y-up, baseline at 0; the panel draws y-down.
fn command_points(command: &Command) -> (u8, [[f32; 2]; 3]) {
    match *command {
        Command::MoveTo(x, y) => (TAG_MOVE, [[x, y], [0.0, 0.0], [0.0, 0.0]]),
        Command::LineTo(x, y) => (TAG_LINE, [[x, y], [0.0, 0.0], [0.0, 0.0]]),
        Command::QuadTo(x1, y1, x, y) => (TAG_QUAD, [[x1, y1], [x, y], [0.0, 0.0]]),
        Command::CurveTo(x1, y1, x2, y2, x, y) => {
            (TAG_CUBIC, [[x1, y1], [x2, y2], [x, y]])
        }
        Command::Close => (TAG_CLOSE, [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_f32(bytes: &[u8], at: usize) -> f32 {
        f32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    }

    #[test]
    fn shaping_emits_outline_commands() {
        let stream = shape_text("Ag", None, 48.0, false, false, PreviewTextAlign::Left);
        let min_x = read_f32(&stream, 0);
        let max_x = read_f32(&stream, 8);
        let count = u32::from_le_bytes(stream[16..20].try_into().expect("four bytes"));
        assert!(count > 4, "two glyphs carry several outlines, measured {count}");
        assert!(max_x > min_x, "the run advances, measured {min_x}..{max_x}");
        assert!(stream.len() == 20 + count as usize * 25, "the wire format is fixed-size");
    }

    #[test]
    fn shaping_is_deterministic() {
        let first = shape_text("Miniter", None, 32.0, true, false, PreviewTextAlign::Left);
        let second = shape_text("Miniter", None, 32.0, true, false, PreviewTextAlign::Left);
        assert_eq!(first, second, "the same input yields the same stream");
    }

    #[test]
    fn centered_text_sits_back_over_the_origin() {
        let left = shape_text("abc", None, 40.0, false, false, PreviewTextAlign::Left);
        let centre = shape_text("abc", None, 40.0, false, false, PreviewTextAlign::Center);
        let left_width = read_f32(&left, 8) - read_f32(&left, 0);
        let centre_min = read_f32(&centre, 0);
        assert!(
            (centre_min + left_width / 2.0).abs() < 1.0,
            "centred text starts half a run left of the origin, measured {centre_min} for a {left_width} run"
        );
    }

    #[test]
    fn a_larger_size_advances_further() {
        let small = shape_text("Ag", None, 16.0, false, false, PreviewTextAlign::Left);
        let large = shape_text("Ag", None, 64.0, false, false, PreviewTextAlign::Left);
        let small_width = read_f32(&small, 8) - read_f32(&small, 0);
        let large_width = read_f32(&large, 8) - read_f32(&large, 0);
        assert!(
            large_width > small_width * 3.0,
            "quadruple the size, measured {small_width} vs {large_width}"
        );
    }

    #[test]
    fn an_empty_or_degenerate_request_shapes_nothing() {
        assert!(shape_text("", None, 48.0, false, false, PreviewTextAlign::Left).is_empty());
        assert!(shape_text("Ag", None, 0.0, false, false, PreviewTextAlign::Left).is_empty());
        assert!(shape_text("Ag", None, f32::NAN, false, false, PreviewTextAlign::Left).is_empty());
    }

    #[test]
    fn an_unknown_family_still_shapes_with_the_fallback_face() {
        let named = shape_text("Ag", Some("no-such-family"), 48.0, false, false, PreviewTextAlign::Left);
        let fallback = shape_text("Ag", None, 48.0, false, false, PreviewTextAlign::Left);
        assert!(!named.is_empty(), "an unknown family falls back, it does not vanish");
        assert!(read_f32(&named, 8) > read_f32(&named, 0));
        assert_eq!(
            read_f32(&fallback, 8) - read_f32(&fallback, 0),
            read_f32(&named, 8) - read_f32(&named, 0),
            "the fallback face is the same face"
        );
    }
}