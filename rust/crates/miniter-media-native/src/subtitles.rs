//! Lenient subtitle-cue parsing shared by every export path.
//!
//! Single home for SRT block parsing (previously copied in three places)
//! and the ASS `Dialogue:` splitter. Supported input:
//!
//! - BOM stripped, CRLF/CR normalized, blank-line block split.
//! - Optional numeric sequence line; `-->` line found by scan, with VTT
//!   cue settings after the end timestamp ignored.
//! - Timestamps `hh:mm:ss,ms`, `hh:mm:ss.ms`, `mm:ss.ms`, bare `ss.ms`.
//! - ASS/SSA via `reassarus-core`, with the `Dialogue:` splitter as
//!   fallback when the script fails to parse.

use crate::export_shared::strip_ass_override_tags;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSubtitleCue {
    pub start_us: i64,
    pub end_us: i64,
    pub text: String,
}

/// Parse SRT (or VTT, which degrades gracefully) content into cues.
pub fn parse_srt_content(content: &str) -> Vec<ParsedSubtitleCue> {
    let normalized = content
        .strip_prefix('\u{FEFF}')
        .unwrap_or(content)
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        if lines.iter().all(|l| l.trim().is_empty()) {
            continue;
        }
        let mut cursor = 0usize;
        if !lines.is_empty() && lines[cursor].trim().chars().all(|c| c.is_ascii_digit()) {
            cursor += 1;
        }
        let mut timing: Option<(i64, i64)> = None;
        while cursor < lines.len() {
            let line = lines[cursor].trim();
            if line.contains("-->") {
                let mut parts = line.split("-->");
                let start = parts.next().map(str::trim).unwrap_or("");
                let end = parts
                    .next()
                    .map(|e| e.split_whitespace().next().unwrap_or("").trim())
                    .unwrap_or("");
                match (parse_timestamp_us(start), parse_timestamp_us(end)) {
                    (Some(s), Some(e)) => {
                        timing = Some((s, e));
                        cursor += 1;
                        break;
                    }
                    _ => cursor += 1,
                }
            } else {
                cursor += 1;
            }
        }
        let Some((start_us, end_us)) = timing else {
            continue;
        };
        if end_us <= start_us || cursor >= lines.len() {
            continue;
        }
        let text = lines[cursor..].join("\n").trim().to_string();
        if text.is_empty() {
            continue;
        }
        cues.push(ParsedSubtitleCue {
            start_us,
            end_us,
            text,
        });
    }

    cues.sort_by_key(|c| c.start_us);
    cues
}

/// Parse a single SRT/VTT timestamp into microseconds.
/// Accepts `hh:mm:ss,ms`, `hh:mm:ss.ms`, `mm:ss.ms`, and bare seconds.
pub fn parse_timestamp_us(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (time_part, frac_part) = match trimmed.split_once([',', '.']) {
        Some((t, f)) => (t, f.trim()),
        None => {
            return parse_hms_to_us(trimmed, None);
        }
    };
    if frac_part.is_empty() || !frac_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut ms_str = frac_part.to_string();
    while ms_str.len() < 3 {
        ms_str.push('0');
    }
    ms_str.truncate(3);
    let ms: i64 = ms_str.parse().ok()?;
    parse_hms_to_us(time_part, Some(ms))
}

fn parse_hms_to_us(time_part: &str, ms: Option<i64>) -> Option<i64> {
    let fields: Vec<&str> = time_part.split(':').collect();
    let (h, m, s) = match fields.as_slice() {
        [s] => (0i64, 0i64, s.parse::<i64>().ok()?),
        [m, s] => (0i64, m.parse::<i64>().ok()?, s.parse::<i64>().ok()?),
        [h, m, s] => (
            h.parse::<i64>().ok()?,
            m.parse::<i64>().ok()?,
            s.parse::<i64>().ok()?,
        ),
        _ => return None,
    };
    if h < 0 || !(0..60).contains(&m) || !(0..60).contains(&s) {
        return None;
    }
    let ms = ms.unwrap_or(0);
    Some(((h * 3600 + m * 60 + s) * 1_000 + ms) * 1_000)
}

/// Parse ASS/SSA content into plain-text cues. Tries `reassarus-core`
/// first, then the `Dialogue:` splitter below, so a malformed header
/// never drops every cue. Same path on every target.
pub fn parse_ass_content(content: &str, preserve_styles: bool) -> Vec<ParsedSubtitleCue> {
    match parse_ass_with_reassarus(content, preserve_styles) {
        Some(cues) if !cues.is_empty() => return cues,
        _ => {}
    }
    parse_ass_dialogue_lines(content)
}

fn parse_ass_with_reassarus(
    content: &str,
    preserve_styles: bool,
) -> Option<Vec<ParsedSubtitleCue>> {
    let script = reassarus_core::Script::parse(content).ok()?;
    let mut cues = Vec::new();
    for section in script.sections() {
        let reassarus_core::Section::Events(events) = section else {
            continue;
        };
        for event in events {
            if !event.is_dialogue() {
                continue;
            }
            let start_cs = event.start_time_cs().ok()?;
            let end_cs = event.end_time_cs().ok()?;
            if end_cs <= start_cs {
                continue;
            }
            let mut text = event
                .text
                .replace("\\N", "\n")
                .replace("\\n", "\n")
                .replace("\\h", " ");
            if !preserve_styles {
                text = strip_ass_override_tags(&text);
            }
            let text = text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            cues.push(ParsedSubtitleCue {
                start_us: start_cs as i64 * 10_000,
                end_us: end_cs as i64 * 10_000,
                text,
            });
        }
    }
    cues.sort_by_key(|c| c.start_us);
    Some(cues)
}

/// `Dialogue:` line parser, used when the full ASS parse rejects the file.
fn parse_ass_dialogue_lines(content: &str) -> Vec<ParsedSubtitleCue> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        let Some(payload) = trimmed.strip_prefix("Dialogue:") else {
            continue;
        };
        let fields: Vec<&str> = payload.splitn(10, ',').collect();
        if fields.len() < 10 {
            continue;
        }
        let (Some(start_us), Some(end_us)) = (
            parse_ass_timestamp_us(fields[1].trim()),
            parse_ass_timestamp_us(fields[2].trim()),
        ) else {
            continue;
        };
        if end_us <= start_us {
            continue;
        }
        let text = normalize_ass_text(fields[9]).trim().to_string();
        if text.is_empty() {
            continue;
        }
        cues.push(ParsedSubtitleCue {
            start_us,
            end_us,
            text,
        });
    }
    cues.sort_by_key(|c| c.start_us);
    cues
}

fn normalize_ass_text(input: &str) -> String {
    let text = input
        .replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", " ");
    strip_ass_override_tags(&text)
}

/// ASS timestamps are `h:mm:ss.cc` (centiseconds, 1-2+ digits accepted).
fn parse_ass_timestamp_us(value: &str) -> Option<i64> {
    let mut hms = value.trim().split(':');
    let h: i64 = hms.next()?.parse().ok()?;
    let m: i64 = hms.next()?.parse().ok()?;
    let sec_frac = hms.next()?;
    if hms.next().is_some() || h < 0 {
        return None;
    }
    let mut sf = sec_frac.split('.');
    let s: i64 = sf.next()?.parse().ok()?;
    let cs_str = sf.next()?;
    if sf.next().is_some() || cs_str.is_empty() {
        return None;
    }
    if !cs_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let cs: i64 = if cs_str.len() == 1 {
        cs_str.parse::<i64>().ok()?.saturating_mul(10)
    } else {
        cs_str.get(0..2)?.parse::<i64>().ok()?
    };
    if !(0..60).contains(&m) || !(0..60).contains(&s) {
        return None;
    }
    Some((h * 3600 + m * 60 + s) * 1_000_000 + cs * 10_000)
}

/// Display styling for one ASS/SSA cue, resolved from its named style plus
/// inline override tags (`\pos`, `\c`, `\an`, `\fs`, `\b`, `\i`). Colours are
/// RGBA bytes; `position` is normalized by PlayRes; `alignment` is the ASS
/// numpad value (1..=9); sizes stay in PlayRes units (`playres_y` scales them
/// to a canvas).
#[derive(Debug, Clone, PartialEq)]
pub struct AssCueStyle {
    pub color: Option<[u8; 4]>,
    pub outline_color: Option<[u8; 4]>,
    pub outline_width: f32,
    pub shadow: bool,
    pub bold: bool,
    pub italic: bool,
    pub font_size: Option<f32>,
    pub position: Option<(f32, f32)>,
    pub alignment: u8,
    pub playres_y: f32,
}

impl Default for AssCueStyle {
    fn default() -> Self {
        Self {
            color: None,
            outline_color: None,
            outline_width: 0.0,
            shadow: false,
            bold: false,
            italic: false,
            font_size: None,
            position: None,
            alignment: 2,
            playres_y: 288.0,
        }
    }
}

/// Parse an ASS/SSA script's styles and Dialogue overrides into per-cue
/// styling keyed by (start_us, end_us). Lenient like the cue parser: unknown
/// or malformed pieces fall back to the defaults above.
pub fn ass_cue_styles(content: &str) -> std::collections::HashMap<(i64, i64), AssCueStyle> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut playres_x = 384.0f32;
    let mut playres_y = 288.0f32;
    let mut styles: std::collections::HashMap<String, AssCueStyle> = std::collections::HashMap::new();
    let mut style_format: Vec<String> = Vec::new();
    let mut event_format: Vec<String> = Vec::new();
    let mut dialogues: Vec<(i64, i64, String, String)> = Vec::new();
    let mut section = "";
    for line in normalized.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix('[') {
            section = name.trim_end_matches(']').trim();
            continue;
        }
        if section.eq_ignore_ascii_case("Script Info") {
            if let Some(v) = trimmed.strip_prefix("PlayResX:") {
                if let Ok(x) = v.trim().parse::<f32>() { playres_x = x; }
            } else if let Some(v) = trimmed.strip_prefix("PlayResY:") {
                if let Ok(y) = v.trim().parse::<f32>() { playres_y = y; }
            }
            continue;
        }
        if section.eq_ignore_ascii_case("V4+ Styles") || section.eq_ignore_ascii_case("V4 Styles") {
            if let Some(fmt) = trimmed.strip_prefix("Format:") {
                style_format = fmt.split(',').map(|f| f.trim().to_ascii_lowercase()).collect();
            } else if let Some(payload) = trimmed.strip_prefix("Style:") {
                let style = parse_ass_style_line(payload, &style_format);
                if let Some(name) = style.0 {
                    let mut s = style.1;
                    s.playres_y = playres_y;
                    styles.insert(name, s);
                }
            }
            continue;
        }
        if section.eq_ignore_ascii_case("Events") {
            if let Some(fmt) = trimmed.strip_prefix("Format:") {
                event_format = fmt.split(',').map(|f| f.trim().to_ascii_lowercase()).collect();
            } else if let Some(payload) = trimmed.strip_prefix("Dialogue:") {
                let fmt = if event_format.is_empty() { default_event_format() } else { event_format.clone() };
                let fields: Vec<&str> = payload.splitn(fmt.len(), ',').collect();
                if fields.len() < fmt.len() { continue; }
                let get = |name: &str| fmt.iter().position(|f| f == name).and_then(|i| fields.get(i).copied()).map(str::trim);
                let (Some(start), Some(end)) = (get("start").and_then(parse_ass_timestamp_us), get("end").and_then(parse_ass_timestamp_us)) else { continue; };
                let style_name = get("style").unwrap_or("Default").to_string();
                let text = get("text").unwrap_or("").to_string();
                dialogues.push((start, end, style_name, text));
            }
        }
    }
    let mut out = std::collections::HashMap::new();
    for (start, end, style_name, text) in dialogues {
        let mut s = styles.get(&style_name).cloned().unwrap_or_default();
        s.playres_y = playres_y;
        apply_ass_override_tags(&text, &mut s, playres_x, playres_y);
        out.entry((start, end)).or_insert(s);
    }
    out
}

fn default_event_format() -> Vec<String> {
    ["layer", "start", "end", "style", "name", "marginl", "marginr", "marginv", "effect", "text"]
        .iter().map(|s| s.to_string()).collect()
}

fn parse_ass_style_line(payload: &str, format: &[String]) -> (Option<String>, AssCueStyle) {
    let fmt: Vec<String> = if format.is_empty() {
        ["name", "fontname", "fontsize", "primarycolour", "secondarycolour", "outlinecolour", "backcolour", "bold", "italic", "underline", "strikeout", "scalex", "scaley", "spacing", "angle", "borderstyle", "outline", "shadow", "alignment", "marginl", "marginr", "marginv", "encoding"]
            .iter().map(|s| s.to_string()).collect()
    } else {
        format.to_vec()
    };
    let fields: Vec<&str> = payload.splitn(fmt.len(), ',').collect();
    let get = |name: &str| fmt.iter().position(|f| f == name).and_then(|i| fields.get(i).copied()).map(str::trim);
    let mut s = AssCueStyle::default();
    if let Some(v) = get("primarycolour") { s.color = parse_ass_colour(v); }
    if let Some(v) = get("outlinecolour") { s.outline_color = parse_ass_colour(v); }
    if let Some(v) = get("fontsize") { s.font_size = v.parse::<f32>().ok(); }
    if let Some(v) = get("bold") { s.bold = v == "-1" || v == "1"; }
    if let Some(v) = get("italic") { s.italic = v == "-1" || v == "1"; }
    if let Some(v) = get("outline") { s.outline_width = v.parse::<f32>().unwrap_or(0.0); }
    if let Some(v) = get("shadow") { s.shadow = v.parse::<f32>().map(|x| x > 0.0).unwrap_or(false); }
    if let Some(v) = get("alignment") { if let Ok(a) = v.parse::<u8>() { s.alignment = a; } }
    (get("name").map(str::to_string), s)
}

/// ASS colour `&HAABBGGRR` (alpha inverted: 0 = opaque) to RGBA bytes.
fn parse_ass_colour(value: &str) -> Option<[u8; 4]> {
    let hex = value.trim().trim_start_matches('&').trim_start_matches(['H', 'h']).trim_end_matches('&');
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) { return None; }
    let padded = format!("{:0>8}", hex);
    let n = u32::from_str_radix(&padded[padded.len() - 8..], 16).ok()?;
    let a = 255 - ((n >> 24) & 0xFF) as u8;
    Some([(n & 0xFF) as u8, ((n >> 8) & 0xFF) as u8, ((n >> 16) & 0xFF) as u8, a])
}

fn apply_ass_override_tags(text: &str, style: &mut AssCueStyle, playres_x: f32, playres_y: f32) {
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let Some(close_rel) = rest[open..].find('}') else { break };
        let block = &rest[open + 1..open + close_rel];
        for tag in block.split('\\') {
            let tag = tag.trim();
            if let Some(args) = tag.strip_prefix("pos(").and_then(|a| a.strip_suffix(')')) {
                let mut it = args.split(',');
                if let (Some(x), Some(y)) = (it.next().and_then(|v| v.trim().parse::<f32>().ok()), it.next().and_then(|v| v.trim().parse::<f32>().ok())) {
                    style.position = Some((x / playres_x.max(1.0), y / playres_y.max(1.0)));
                }
            } else if let Some(n) = tag.strip_prefix("an") {
                if let Ok(a) = n.trim().parse::<u8>() { style.alignment = a; }
            } else if let Some(c) = tag.strip_prefix("1c").or_else(|| tag.strip_prefix('c')) {
                if let Some(colour) = parse_ass_colour(c.trim()) { style.color = Some(colour); }
            } else if let Some(c) = tag.strip_prefix("3c") {
                if let Some(colour) = parse_ass_colour(c.trim()) { style.outline_color = Some(colour); }
            } else if let Some(n) = tag.strip_prefix("fs") {
                if let Ok(fs) = n.trim().parse::<f32>() { style.font_size = Some(fs); }
            } else if let Some(n) = tag.strip_prefix('b') {
                if let Ok(v) = n.trim().parse::<i32>() { style.bold = v != 0; }
            } else if let Some(n) = tag.strip_prefix('i') {
                if let Ok(v) = n.trim().parse::<i32>() { style.italic = v != 0; }
            }
        }
        rest = &rest[open + close_rel + 1..];
    }
}

/// Find the cue text active at `timestamp_us` (first match wins).
pub fn cue_text_at(cues: &[ParsedSubtitleCue], timestamp_us: i64) -> Option<String> {
    cues.iter().find_map(|cue| {
        if timestamp_us >= cue.start_us && timestamp_us < cue.end_us {
            Some(cue.text.clone())
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_basic_cues_parse() {
        let content =
            "1\n00:00:01,000 --> 00:00:02,500\nHello\n\n2\n00:00:03,000 --> 00:00:04,000\nWorld\n";
        let cues = parse_srt_content(content);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_us, 1_000_000);
        assert_eq!(cues[0].end_us, 2_500_000);
        assert_eq!(cues[0].text, "Hello");
    }

    #[test]
    fn srt_tolerates_bom_crlf_and_missing_sequence() {
        let content = "\u{FEFF}WEBVTT-ish\r\n\r\n00:00.000 --> 00:01.500 align:center\nHi\r\n\r\n";
        let cues = parse_srt_content(content);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Hi");
        assert_eq!(cues[0].end_us, 1_500_000);
    }

    #[test]
    fn srt_cue_identifier_line_is_skipped() {
        let content = "cue-1\n00:00:01.000 --> 00:00:02.000\nText\n";
        let cues = parse_srt_content(content);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Text");
    }

    #[test]
    fn srt_multiline_text_preserved() {
        let content = "1\n00:00:01,000 --> 00:00:02,000\nLine one\nLine two\n";
        let cues = parse_srt_content(content);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Line one\nLine two");
    }

    #[test]
    fn srt_rejects_bad_timing_and_empty_text() {
        let content = "1\nnot a timing line\nText\n\n2\n00:00:03,000 --> 00:00:02,000\nBackwards\n\n3\n00:00:05,000 --> 00:00:06,000\n\n";
        assert!(parse_srt_content(content).is_empty());
    }

    #[test]
    fn timestamp_formats() {
        assert_eq!(parse_timestamp_us("00:00:01,000"), Some(1_000_000));
        assert_eq!(parse_timestamp_us("00:00:01.5"), Some(1_500_000));
        assert_eq!(parse_timestamp_us("01:02.250"), Some(62_250_000));
        assert_eq!(parse_timestamp_us("1:02:03,4567"), Some(3_723_456_000));
        assert_eq!(parse_timestamp_us("00:00:01"), Some(1_000_000));
        assert_eq!(parse_timestamp_us(""), None);
        assert_eq!(parse_timestamp_us("nope"), None);
        assert_eq!(parse_timestamp_us("00:77:01,000"), None);
    }

    #[test]
    fn ass_dialogue_lines_parse_with_style_strip() {
        let content =
            "[Events]\nDialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,{\\b1}Hi\\Nthere\n";
        let cues = parse_ass_dialogue_lines(content);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].start_us, 1_000_000);
        assert_eq!(cues[0].end_us, 2_500_000);
        assert_eq!(cues[0].text, "Hi\nthere");
    }

    #[test]
    fn ass_timestamp_centiseconds() {
        assert_eq!(parse_ass_timestamp_us("0:00:01.00"), Some(1_000_000));
        assert_eq!(parse_ass_timestamp_us("0:00:01.5"), Some(1_500_000));
        assert_eq!(parse_ass_timestamp_us("1:02:03.45"), Some(3_723_450_000));
        assert_eq!(parse_ass_timestamp_us("bad"), None);
    }

    #[test]
    fn cue_text_at_first_match() {
        let cues = vec![
            ParsedSubtitleCue {
                start_us: 0,
                end_us: 1_000_000,
                text: "A".into(),
            },
            ParsedSubtitleCue {
                start_us: 2_000_000,
                end_us: 3_000_000,
                text: "B".into(),
            },
        ];
        assert_eq!(cue_text_at(&cues, 500_000).as_deref(), Some("A"));
        assert_eq!(cue_text_at(&cues, 1_500_000), None);
        assert_eq!(cue_text_at(&cues, 2_500_000).as_deref(), Some("B"));
    }

    #[test]
    fn ass_cue_styles_resolve_style_and_overrides() {
        let content = "[Script Info]\nPlayResX: 128\nPlayResY: 96\n\n"
            .to_string()
            + "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n"
            + "Style: Default,Arial,20,&H00FFFFFF,&H00000000,&H00202020,&H96000000,0,0,0,0,100,100,0,0,1,2,0,2,2,2,2,1\n\n"
            + "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
            + "Dialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,{\\pos(20,15)\\c&H0000FF&}ASS TARGET\n"
            + "Dialogue: 0,0:00:02.00,0:00:03.00,Default,,0,0,0,,Plain\n";
        let styles = ass_cue_styles(&content);
        let s = styles.get(&(0, 1_000_000)).expect("styled cue");
        assert_eq!(s.color, Some([255, 0, 0, 255]));
        assert_eq!(s.position, Some((20.0 / 128.0, 15.0 / 96.0)));
        assert_eq!(s.font_size, Some(20.0));
        assert_eq!(s.outline_color, Some([32, 32, 32, 255]));
        assert_eq!(s.alignment, 2);
        assert!(!s.bold && !s.italic && !s.shadow);
        let plain = styles.get(&(2_000_000, 3_000_000)).expect("style-only cue");
        assert_eq!(plain.color, Some([255, 255, 255, 255]));
        assert_eq!(plain.position, None);
    }
}
