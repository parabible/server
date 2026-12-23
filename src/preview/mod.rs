//! Link-preview cards: 1200x630 PNGs of a passage or a search, in the design of
//! the clients' fixed card (legacy-client/scripts/og-card.mjs). Texts in
//! columns as the reader sets them, the words a search found marked as its
//! hits, and the parabible.com lockup on a band at the foot.
//!
//! Text is shaped with rustybuzz (HarfBuzz's shaping in Rust), so Hebrew points
//! and cantillation sit where the font places them, and each glyph's outline is
//! filled with tiny-skia. No browser and no system fonts: Ubuntu is built in
//! (src/preview/assets), and SBL BibLit, whose licence is for non-commercial
//! use, is read from `PREVIEW_FONT` (assets/fonts).

use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use rustybuzz::{Direction, Face, UnicodeBuffer};
use std::sync::OnceLock;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Transform};

use crate::config::CONFIG;

pub const WIDTH: u32 = 1200;
pub const HEIGHT: u32 = 630;
const BAND: f32 = 120.0;
const PAD: f32 = 48.0;

static UBUNTU: &[u8] = include_bytes!("assets/Ubuntu-Regular.ttf");
static UBUNTU_MEDIUM: &[u8] = include_bytes!("assets/Ubuntu-Medium.ttf");
static UBUNTU_BOLD: &[u8] = include_bytes!("assets/Ubuntu-Bold.ttf");
static LOGO: &[u8] = include_bytes!("assets/parabible-196.png");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Font {
    BibLit,
    Ubuntu,
    UbuntuMedium,
    UbuntuBold,
}

/// The fonts, in the order of `Font`; `None` when SBL BibLit cannot be read.
fn faces() -> Option<&'static [Face<'static>; 4]> {
    static FACES: OnceLock<Option<[Face<'static>; 4]>> = OnceLock::new();
    FACES
        .get_or_init(|| {
            let path = &CONFIG.preview_font;
            let biblit = match read_font(path) {
                Ok(face) => face,
                Err(err) => {
                    tracing::warn!(%err, path, "no font for preview cards; serving the fixed card");
                    return None;
                }
            };
            let load = |data: &'static [u8]| Face::from_slice(data, 0).expect("built-in font");
            Some([biblit, load(UBUNTU), load(UBUNTU_MEDIUM), load(UBUNTU_BOLD)])
        })
        .as_ref()
}

/// A font file, kept for the life of the process.
fn read_font(path: &str) -> Result<Face<'static>, String> {
    let data = std::fs::read(path).map_err(|err| err.to_string())?;
    // Parsed before it is leaked, so a file that is no font is not kept.
    Face::from_slice(&data, 0).ok_or("not a font")?;
    Ok(Face::from_slice(data.leak(), 0).expect("parsed above"))
}

/// Whether cards can be drawn. The first call reads the font.
pub fn ready() -> bool {
    faces().is_some()
}

fn face(font: Font) -> &'static Face<'static> {
    &faces().expect("cards are drawn only when `ready`")[font as usize]
}

/// A word of a passage, and whether the search found it or a word aligned to what it found.
#[derive(Clone, Debug, Default)]
pub struct Word {
    pub text: String,
    /// a hit: a full chip behind it
    pub hot: bool,
    /// aligned to a hit (the original a translation renders, a version's rendering of it): a band under it,
    /// as the reader marks it (.hit-aligned)
    pub aligned: bool,
}

/// One text's column: its name, and whether it runs right to left.
#[derive(Clone, Debug)]
pub struct Column {
    pub label: String,
    pub rtl: bool,
    /// the script it is set in: Hebrew and Greek in SBL BibLit, the rest in Ubuntu
    pub script: Script,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Script {
    Hebrew,
    Greek,
    Latin,
}

/// One result (or the passage): its reference, and its words in each column.
#[derive(Clone, Debug)]
pub struct Row {
    pub reference: Option<String>,
    pub cells: Vec<Vec<Word>>,
}

/// What leads the card: the terms searched, as chips, and what was found; or the passage's place.
#[derive(Clone, Debug)]
pub enum Piece {
    Chip(String),
    Text(String),
}

#[derive(Clone, Debug)]
pub struct Card {
    pub heading: Vec<Piece>,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}

// === Colours, as the clients have them ===

const INK: (u8, u8, u8) = (0x21, 0x21, 0x21);
const MUTED: (u8, u8, u8) = (0x60, 0x5e, 0x5c);
const RULE: (u8, u8, u8) = (0xed, 0xeb, 0xe9);
const BLUE: (u8, u8, u8) = (0x10, 0x6e, 0xbe);

fn paint(rgb: (u8, u8, u8), alpha: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(rgb.0, rgb.1, rgb.2, alpha);
    p.anti_alias = true;
    p
}

// === Shaping ===

struct Shaped {
    glyphs: Vec<(GlyphId, f32, f32, f32)>, // glyph, x advance, x offset, y offset (font units)
    advance: f32,
    font: Font,
}

fn shape(text: &str, font: Font, rtl: bool) -> Shaped {
    let f = face(font);
    let mut buf = UnicodeBuffer::new();
    buf.push_str(text);
    buf.set_direction(if rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    buf.guess_segment_properties();
    let out = rustybuzz::shape(f, &[], buf);
    let glyphs: Vec<_> = out
        .glyph_infos()
        .iter()
        .zip(out.glyph_positions())
        .map(|(i, p)| {
            (
                GlyphId(i.glyph_id as u16),
                p.x_advance as f32,
                p.x_offset as f32,
                p.y_offset as f32,
            )
        })
        .collect();
    let advance = glyphs.iter().map(|g| g.1).sum();
    Shaped {
        glyphs,
        advance,
        font,
    }
}

impl Shaped {
    fn width(&self, size: f32) -> f32 {
        self.advance * size / face(self.font).units_per_em() as f32
    }
}

struct Outline<'a> {
    pb: &'a mut PathBuilder,
    x: f32,
    y: f32,
    k: f32,
}

impl OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.x + x * self.k, self.y - y * self.k);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.x + x * self.k, self.y - y * self.k);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.pb.quad_to(
            self.x + x1 * self.k,
            self.y - y1 * self.k,
            self.x + x * self.k,
            self.y - y * self.k,
        );
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.x + x1 * self.k,
            self.y - y1 * self.k,
            self.x + x2 * self.k,
            self.y - y2 * self.k,
            self.x + x * self.k,
            self.y - y * self.k,
        );
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

/// Draw shaped text with its left edge at `x` on the baseline `y`.
fn draw(pixmap: &mut Pixmap, s: &Shaped, size: f32, x: f32, y: f32, colour: &Paint) {
    let f = face(s.font);
    let k = size / f.units_per_em() as f32;
    let mut pb = PathBuilder::new();
    let mut pen = x;
    for &(g, ax, dx, dy) in &s.glyphs {
        let mut o = Outline {
            pb: &mut pb,
            x: pen + dx * k,
            y: y - dy * k,
            k,
        };
        f.outline_glyph(g, &mut o);
        pen += ax * k;
    }
    if let Some(path) = pb.finish() {
        pixmap.fill_path(
            &path,
            colour,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn rounded(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, colour: &Paint) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.fill_path(
            &path,
            colour,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, colour: &Paint) {
    if let Some(r) = Rect::from_xywh(x, y, w, h) {
        pixmap.fill_rect(r, colour, Transform::identity(), None);
    }
}

/// The font a word is set in: Hebrew and Greek in SBL BibLit whatever the column, the rest in the column's.
fn font_for(text: &str, column: Script) -> Font {
    let biblical = text.chars().any(|c| matches!(c as u32, 0x0370..=0x03FF | 0x1F00..=0x1FFF | 0x0590..=0x05FF | 0xFB1D..=0xFB4F));
    if biblical || column != Script::Latin {
        Font::BibLit
    } else {
        Font::Ubuntu
    }
}

fn is_rtl(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c as u32, 0x0590..=0x05FF | 0xFB1D..=0xFB4F))
}

// === Layout ===

/// Type sizes for a column's script: larger when the card shows one passage than when it shows several results.
fn size_for(script: Script, large: bool) -> f32 {
    match (script, large) {
        (Script::Hebrew, true) => 52.0,
        (Script::Greek, true) => 41.0,
        (Script::Latin, true) => 35.0,
        (Script::Hebrew, false) => 36.0,
        (Script::Greek, false) => 29.0,
        (Script::Latin, false) => 25.0,
    }
}

struct Placed {
    shaped: Shaped,
    hot: bool,
    aligned: bool,
}

/// A column's words broken into lines no wider than `max`.
fn lines(words: &[Word], column: &Column, size: f32, max: f32) -> (Vec<Vec<Placed>>, f32) {
    let space = shape(" ", font_for("", column.script), column.rtl).width(size);
    let mut out: Vec<Vec<Placed>> = vec![vec![]];
    let mut w = 0.0;
    for word in words {
        let shaped = shape(
            &word.text,
            font_for(&word.text, column.script),
            column.rtl || is_rtl(&word.text),
        );
        let ww = shaped.width(size);
        if w > 0.0 && w + space + ww > max {
            out.push(vec![]);
            w = 0.0;
        }
        w += if w > 0.0 { space } else { 0.0 } + ww;
        out.last_mut().unwrap().push(Placed {
            shaped,
            hot: word.hot,
            aligned: word.aligned && !word.hot,
        });
    }
    if out.last().map(|l| l.is_empty()).unwrap_or(false) {
        out.pop();
    }
    (out, space)
}

#[allow(clippy::too_many_arguments)]
fn draw_lines(
    pixmap: &mut Pixmap,
    lines: &[Vec<Placed>],
    space: f32,
    size: f32,
    leading: f32,
    x: f32,
    top: f32,
    max: f32,
    rtl: bool,
) {
    let ink = paint(INK, 255);
    let hit = paint(BLUE, 115);
    let band = paint(BLUE, 107);
    for (i, line) in lines.iter().enumerate() {
        let baseline = top + leading * i as f32 + size * 1.0;
        let total: f32 = line.iter().map(|p| p.shaped.width(size)).sum::<f32>()
            + space * (line.len().saturating_sub(1)) as f32;
        let mut pen = if rtl { x + max - total } else { x };
        // A right-to-left line's first word is its rightmost.
        let order: Vec<&Placed> = if rtl {
            line.iter().rev().collect()
        } else {
            line.iter().collect()
        };
        for p in order {
            let w = p.shaped.width(size);
            if p.hot {
                rounded(
                    pixmap,
                    pen - size * 0.07,
                    baseline - size * 0.9,
                    w + size * 0.14,
                    size * 1.2,
                    3.0,
                    &hit,
                );
            } else if p.aligned {
                // The lower 36% of the word's box, as the reader's .hit-aligned::after.
                rounded(
                    pixmap,
                    pen - 1.0,
                    baseline + size * 0.3 - size * 1.2 * 0.36,
                    w + 2.0,
                    size * 1.2 * 0.36,
                    2.0,
                    &band,
                );
            }
            draw(pixmap, &p.shaped, size, pen, baseline, &ink);
            pen += w + space;
        }
    }
}

/// The card as a PNG.
pub fn render(card: &Card) -> Vec<u8> {
    let mut pixmap = Pixmap::new(WIDTH, HEIGHT).expect("card size");
    pixmap.fill(tiny_skia::Color::WHITE);
    let width = WIDTH as f32 - PAD * 2.0;
    let bottom = HEIGHT as f32 - BAND - 18.0;

    // Heading: the search's terms as chips, then what it found; or the passage's place.
    let mut y = 34.0;
    let heading_size = 30.0;
    let mut x = PAD;
    for piece in &card.heading {
        match piece {
            Piece::Chip(text) => {
                let s = shape(text, font_for(text, Script::Latin), is_rtl(text));
                let size = if s.font == Font::BibLit {
                    heading_size * 1.15
                } else {
                    heading_size
                };
                let w = s.width(size);
                rounded(
                    &mut pixmap,
                    x,
                    y - 2.0,
                    w + 28.0,
                    50.0,
                    12.0,
                    &paint(BLUE, 235),
                );
                draw(
                    &mut pixmap,
                    &s,
                    size,
                    x + 14.0,
                    y + 34.0,
                    &paint((255, 255, 255), 255),
                );
                x += w + 28.0 + 14.0;
            }
            Piece::Text(text) => {
                let s = shape(text, Font::UbuntuMedium, false);
                draw(&mut pixmap, &s, heading_size, x, y + 34.0, &paint(INK, 255));
                x += s.width(heading_size) + 14.0;
            }
        }
    }
    y += 50.0 + 26.0;

    // Columns: a reference column when the card shows several results.
    let several = card.rows.len() > 1 || card.rows.iter().any(|r| r.reference.is_some());
    let gutter = 30.0;
    let refs = if several { 150.0 } else { 0.0 };
    let n = card.columns.len().max(1) as f32;
    let col = (width - refs - gutter * if several { n } else { n - 1.0 }) / n;
    let col_x =
        |i: usize| PAD + refs + if several { gutter } else { 0.0 } + (col + gutter) * i as f32;

    let label = paint(MUTED, 255);
    for (i, c) in card.columns.iter().enumerate() {
        let s = shape(&c.label, Font::UbuntuBold, false);
        let lx = if c.rtl {
            col_x(i) + col - s.width(17.0)
        } else {
            col_x(i)
        };
        draw(&mut pixmap, &s, 17.0, lx, y + 13.0, &label);
        rect(&mut pixmap, col_x(i), y + 25.0, col, 1.0, &paint(RULE, 255));
    }
    if several {
        rect(&mut pixmap, PAD, y + 25.0, refs, 1.0, &paint(RULE, 255));
    }
    y += 25.0 + 18.0;

    // Rows, as many as fit; the last one cut short rather than left out.
    let large = !several;
    for (r, row) in card.rows.iter().enumerate() {
        if y > bottom - 40.0 {
            break;
        }
        let laid: Vec<_> = card
            .columns
            .iter()
            .zip(&row.cells)
            .map(|(c, words)| {
                let size = size_for(c.script, large);
                let (ls, space) = lines(words, c, size, col);
                (
                    ls,
                    space,
                    size,
                    size * if c.script == Script::Hebrew {
                        1.38
                    } else {
                        1.42
                    },
                )
            })
            .collect();
        let room = bottom - y;
        let height = laid
            .iter()
            .map(|(ls, _, _, lead)| ls.len() as f32 * lead)
            .fold(0.0, f32::max);
        if r > 0 && height > room && room < 80.0 {
            break;
        }
        if let Some(reference) = &row.reference {
            let s = shape(reference, Font::UbuntuMedium, false);
            let size = if s.width(22.0) > refs {
                22.0 * refs / s.width(22.0)
            } else {
                22.0
            };
            draw(&mut pixmap, &s, size, PAD, y + 26.0, &paint(BLUE, 255));
        }
        for (i, (ls, space, size, lead)) in laid.iter().enumerate() {
            let fit = ((room / lead).floor() as usize).max(1).min(ls.len());
            draw_lines(
                &mut pixmap,
                &ls[..fit],
                *space,
                *size,
                *lead,
                col_x(i),
                y,
                col,
                card.columns[i].rtl,
            );
        }
        y += height.min(room) + 16.0;
        if r + 1 < card.rows.len() && y < bottom - 40.0 {
            rect(
                &mut pixmap,
                PAD,
                y - 9.0,
                width,
                1.0,
                &paint((0xf3, 0xf2, 0xf1), 255),
            );
        }
    }

    // Anything that ran past the space for it gives way to the band.
    rect(
        &mut pixmap,
        0.0,
        HEIGHT as f32 - BAND - 18.0,
        WIDTH as f32,
        18.0,
        &paint((255, 255, 255), 255),
    );
    band(&mut pixmap);
    pixmap.encode_png().expect("png")
}

/// The band at the foot, with the lockup the tutorial videos' cards carry at its right
/// (X lays the link's domain over the image's bottom-left corner).
fn band(pixmap: &mut Pixmap) {
    let top = HEIGHT as f32 - BAND;
    rect(pixmap, 0.0, top, WIDTH as f32, BAND, &paint(BLUE, 255));
    let site = shape("parabible.com", Font::UbuntuMedium, false);
    let text_w = site.width(40.0);
    let badge = 76.0;
    let x = WIDTH as f32 - PAD - text_w - 22.0 - badge;
    let y = top + (BAND - badge) / 2.0;
    rounded(
        pixmap,
        x,
        y + 6.0,
        badge,
        badge,
        18.0,
        &paint((0, 0, 0), 40),
    );
    rounded(
        pixmap,
        x,
        y,
        badge,
        badge,
        18.0,
        &paint((255, 255, 255), 255),
    );
    if let Ok(logo) = Pixmap::decode_png(LOGO) {
        let k = 55.0 / logo.width() as f32;
        let off = (badge - 55.0) / 2.0;
        pixmap.draw_pixmap(
            0,
            0,
            logo.as_ref(),
            &PixmapPaint::default(),
            Transform::from_scale(k, k).post_translate(x + off, y + off),
            None,
        );
    }
    draw(
        pixmap,
        &site,
        40.0,
        x + badge + 22.0,
        top + BAND / 2.0 + 14.0,
        &paint((255, 255, 255), 255),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str, hot: &[&str]) -> Vec<Word> {
        s.split_whitespace()
            .map(|w| Word {
                text: w.into(),
                hot: hot.contains(&w),
                aligned: false,
            })
            .collect()
    }

    fn sample(rows: usize) -> Card {
        let row = Row {
            reference: if rows > 1 {
                Some("Genesis 1:1".into())
            } else {
                None
            },
            cells: vec![
                words("בְּרֵאשִׁ֖ית בָּרָ֣א אֱלֹהִ֑ים אֵ֥ת הַשָּׁמַ֖יִם וְאֵ֥ת הָאָֽרֶץ׃", &["בָּרָ֣א"]),
                words(
                    "ἐν ἀρχῇ ἐποίησεν ὁ θεὸς τὸν οὐρανὸν καὶ τὴν γῆν",
                    &["ἐποίησεν"],
                ),
                words(
                    "In the beginning God created the heavens and the earth.",
                    &["created"],
                ),
            ],
        };
        Card {
            heading: if rows > 1 {
                vec![
                    Piece::Chip("ברא".into()),
                    Piece::Text("54 verses in the Old Testament".into()),
                ]
            } else {
                vec![Piece::Text("Genesis 1:1".into())]
            },
            columns: vec![
                Column {
                    label: "BHSA".into(),
                    rtl: true,
                    script: Script::Hebrew,
                },
                Column {
                    label: "LXX".into(),
                    rtl: false,
                    script: Script::Greek,
                },
                Column {
                    label: "NET".into(),
                    rtl: false,
                    script: Script::Latin,
                },
            ],
            rows: vec![row; rows],
        }
    }

    #[test]
    fn a_missing_or_broken_font_is_an_error_and_not_a_panic() {
        assert!(read_font("assets/fonts/absent.ttf").is_err());
        assert!(read_font("Cargo.toml").is_err());
        assert!(read_font("assets/fonts/SBL_BLit.ttf").is_ok());
    }

    #[test]
    fn renders_a_card_of_the_right_size() {
        for rows in [1, 3] {
            let png = render(&sample(rows));
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            let decoded = Pixmap::decode_png(&png).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (WIDTH, HEIGHT));
            // Set PREVIEW_OUT=<dir> to look at them.
            if let Ok(dir) = std::env::var("PREVIEW_OUT") {
                std::fs::write(format!("{dir}/sample-{rows}.png"), &png).unwrap();
            }
        }
    }
}
