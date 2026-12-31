//! The text of a page and where it is, for selecting, copying and searching.
//!
//! A PDF only says where each glyph goes. Spaces and line breaks are worked out
//! from the gaps between them, and the order is the one the file draws them in.

use hayro::hayro_interpret::font::{Glyph as FontGlyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, interpret_page,
};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::{Affine, BezPath, Point, Rect, Vec2};
use serde::{Deserialize, Serialize};

/// Pages with more than this are not made for reading.
const MOST_GLYPHS: usize = 400_000;

/// A character and its box in points, from the top left of the page: left, top,
/// right, bottom. Spaces and line breaks that were worked out have no size.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Glyph(pub char, pub [f32; 4]);

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct PageText {
    pub glyphs: Vec<Glyph>,
}

/// Glyphs next to each other on one page.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Span {
    pub page: u32,
    pub start: u32,
    pub end: u32,
}

impl Glyph {
    fn is_drawn(&self) -> bool {
        self.1[2] > self.1[0] && self.1[3] > self.1[1]
    }
}

impl PageText {
    /// The place between two glyphs that is closest to a point.
    pub fn nearest(&self, x: f32, y: f32) -> usize {
        let mut best = (f32::INFINITY, 0);
        for (index, glyph) in self.glyphs.iter().enumerate() {
            if !glyph.is_drawn() {
                continue;
            }
            let [left, top, right, bottom] = glyph.1;
            let aside = (left - x).max(x - right).max(0.0);
            // Staying on the line matters more than how far along it is.
            let above = (top - y).max(y - bottom).max(0.0) * 4.0;
            let far = aside.hypot(above);
            if far < best.0 {
                let after = x > (left + right) / 2.0;
                best = (far, index + usize::from(after));
            }
        }
        best.1
    }

    /// Whether there is text at a point.
    pub fn covers(&self, x: f32, y: f32) -> bool {
        self.glyphs
            .iter()
            .any(|Glyph(_, [left, top, right, bottom])| {
                (*left..=*right).contains(&x) && (*top..=*bottom).contains(&y)
            })
    }

    /// The boxes around some glyphs, one for each stretch of a line.
    pub fn boxes(&self, start: usize, end: usize) -> Vec<[f32; 4]> {
        let end = end.min(self.glyphs.len());
        let mut boxes: Vec<[f32; 4]> = Vec::new();
        let mut joined = false;
        for glyph in self.glyphs.get(start..end).unwrap_or_default() {
            if !glyph.is_drawn() {
                joined &= glyph.0 != '\n';
                continue;
            }
            let [left, top, right, bottom] = glyph.1;
            match boxes.last_mut().filter(|_| joined) {
                Some(last) => {
                    *last = [
                        last[0].min(left),
                        last[1].min(top),
                        last[2].max(right),
                        last[3].max(bottom),
                    ];
                }
                None => boxes.push(glyph.1),
            }
            joined = true;
        }
        boxes
    }

    /// The word around a place.
    pub fn word(&self, at: usize) -> (usize, usize) {
        self.around(at, |c| c.is_alphanumeric() || matches!(c, '_' | '\'' | '’'))
    }

    pub fn line(&self, at: usize) -> (usize, usize) {
        self.around(at, |c| c != '\n')
    }

    fn around(&self, at: usize, belongs: impl Fn(char) -> bool) -> (usize, usize) {
        let inside = |index: usize| self.glyphs.get(index).is_some_and(|glyph| belongs(glyph.0));
        let at = at.min(self.glyphs.len());
        let mut start = at;
        while start > 0 && inside(start - 1) {
            start -= 1;
        }
        let mut end = at;
        while inside(end) {
            end += 1;
        }
        (start, end)
    }

    pub fn string(&self, start: usize, end: usize) -> String {
        let end = end.min(self.glyphs.len());
        let glyphs = self.glyphs.get(start..end).unwrap_or_default();
        glyphs.iter().map(|glyph| glyph.0).collect()
    }

    /// Where `query` is, whatever its capitals and wherever its lines break.
    pub fn find(&self, query: &str) -> Vec<(usize, usize)> {
        let query: Vec<char> = fold(query.chars().enumerate()).map(|(_, c)| c).collect();
        let glyphs = self.glyphs.iter().map(|glyph| glyph.0).enumerate();
        let (places, text): (Vec<usize>, Vec<char>) = fold(glyphs).unzip();
        let mut found = Vec::new();
        let Some(first) = query.first() else {
            return found;
        };
        let mut at = 0;
        while at + query.len() <= text.len() {
            if text[at] == *first && text[at..at + query.len()] == query[..] {
                found.push((places[at], places[at + query.len() - 1] + 1));
                at += query.len();
            } else {
                at += 1;
            }
        }
        found
    }
}

/// Lower case, and a single space for any stretch of space, with the place that
/// each character came from.
fn fold(text: impl Iterator<Item = (usize, char)>) -> impl Iterator<Item = (usize, char)> {
    let mut after_space = false;
    text.filter(move |(_, c)| {
        let skip = c.is_whitespace() && after_space;
        after_space = c.is_whitespace();
        !skip
    })
    .flat_map(|(at, c)| {
        let c = if c.is_whitespace() { ' ' } else { c };
        c.to_lowercase().map(move |c| (at, c))
    })
}

/// Reads the text of a page.
pub fn extract<'a>(
    page: &'a Page<'a>,
    cache: &InterpreterCache<'a>,
    settings: &InterpreterSettings,
) -> PageText {
    let (width, height) = page.render_dimensions();
    let area = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
    let transform = Affine::new(page.initial_transform(true).as_coeffs());
    let mut context = Context::new(transform, area, cache, page.xref(), settings.clone());
    let mut reader = Reader {
        area,
        glyphs: Vec::new(),
        last: None,
        run: None,
    };
    interpret_page(page, &mut context, &mut reader);
    PageText {
        glyphs: reader.glyphs,
    }
}

/// Listens to a page being drawn and notes down its glyphs.
struct Reader {
    area: Rect,
    glyphs: Vec<Glyph>,
    last: Option<Last>,
    /// Where the last run started and how long it was. Text with an outline is
    /// drawn twice.
    run: Option<(Point, usize)>,
}

struct Last {
    letter: char,
    start: Point,
    end: Point,
    /// The direction of the text, of length one.
    along: Vec2,
    size: f64,
}

impl Reader {
    fn read(&mut self, text: &str, transform: Affine, advance: f64, vertical: bool) {
        let start = transform * Point::ZERO;
        let up = transform * Point::new(0.0, 1000.0) - start;
        let size = up.hypot();
        let across = transform * Point::new(advance, 0.0) - start;
        let step = if vertical { -up } else { across };
        let drawn = [
            (0.0, -220.0),
            (advance, -220.0),
            (advance, 800.0),
            (0.0, 800.0),
        ]
        .map(|(x, y)| transform * Point::new(x, y));
        let mut bounds = Rect::from_points(drawn[0], drawn[1]);
        bounds = bounds.union_pt(drawn[2]).union_pt(drawn[3]);
        if !size.is_finite() || size <= 0.0 || !bounds.is_finite() || !bounds.overlaps(self.area) {
            return;
        }
        let letters = text.chars().flat_map(|c| {
            let ligature = match c {
                'ﬀ' => "ff",
                'ﬁ' => "fi",
                'ﬂ' => "fl",
                'ﬃ' => "ffi",
                'ﬄ' => "ffl",
                'ﬅ' | 'ﬆ' => "st",
                _ => "",
            };
            let single = ligature.is_empty().then_some(match c {
                '\u{ad}' => '-',
                c if c.is_whitespace() || c.is_control() => ' ',
                c => c,
            });
            ligature.chars().chain(single)
        });
        let count = letters.clone().count();
        let Some(first) = letters.clone().next() else {
            return;
        };

        if let Some(last) = &self.last {
            // Shadows and thickened letters are drawn more than once.
            if last.letter == first && (start - last.start).hypot() < last.size * 0.12 {
                return;
            }
            let gap = start - last.end;
            let along = gap.dot(last.along) / last.size;
            let aside = gap.cross(last.along).abs() / last.size;
            let is_new_line = aside > 0.7 || along < -1.5 || along > 4.0;
            if is_new_line {
                self.separate('\n');
            } else if along > 0.17 {
                self.separate(' ');
            }
        }

        let length = step.hypot();
        let along = if length > 0.0 {
            step / length
        } else {
            Vec2::new(1.0, 0.0)
        };
        self.last = Some(Last {
            letter: first,
            start,
            end: start + step,
            along,
            size,
        });
        // A ligature stands for several letters, which share its box.
        let upright = bounds.width() >= bounds.height() * 0.05 && across.y.abs() < size * 0.05;
        for (index, letter) in letters.enumerate() {
            if letter == ' ' && self.glyphs.last().is_none_or(|last| last.0.is_whitespace()) {
                continue;
            }
            let mut part = bounds;
            if count > 1 && upright {
                let each = bounds.width() / count as f64;
                part.x0 = bounds.x0 + each * index as f64;
                part.x1 = part.x0 + each;
            }
            let part = [part.x0, part.y0, part.x1, part.y1].map(|edge| edge as f32);
            self.glyphs.push(Glyph(letter, part));
        }
    }

    fn separate(&mut self, with: char) {
        match self.glyphs.last_mut() {
            Some(last) if last.0 == '\n' => {}
            Some(last) if last.0 == ' ' && with == '\n' => *last = Glyph('\n', [0.0; 4]),
            Some(last) if last.0 == ' ' => {}
            Some(_) => self.glyphs.push(Glyph(with, [0.0; 4])),
            None => {}
        }
    }
}

impl<'a> Device<'a> for Reader {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        if self.glyphs.len() > MOST_GLYPHS {
            return;
        }
        let glyphs = run.glyphs();
        let Some(first) = glyphs.first() else { return };
        let here = (
            props.transform * first.transform() * Point::ZERO,
            glyphs.len(),
        );
        let outlines_the_last = matches!(mode, DrawMode::Stroke(_)) && self.run == Some(here);
        self.run = Some(here);
        if outlines_the_last {
            return;
        }
        let vertical = run.writing_mode() == WritingMode::Vertical;
        for glyph in glyphs {
            let advance = match &**glyph {
                FontGlyph::Outline(glyph) => glyph.advance_width(),
                FontGlyph::Type3(glyph) => glyph.advance_width(),
            };
            let advance = f64::from(advance.unwrap_or(500.0));
            let transform = props.transform * glyph.transform();
            match glyph.as_unicode() {
                Some(text) => {
                    let mut buffer = [0; 4];
                    let text = match &text {
                        BfString::Char(c) => &*c.encode_utf8(&mut buffer),
                        BfString::String(text) => text,
                    };
                    self.read(text, transform, advance, vertical);
                }
                None => self.read("\u{fffd}", transform, advance, vertical),
            }
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines of letters that are ten wide and ten high.
    fn page(text: &str) -> PageText {
        let (mut x, mut y) = (0.0, 0.0);
        let glyphs = text
            .chars()
            .map(|c| {
                if c == '\n' {
                    (x, y) = (0.0, y + 20.0);
                    return Glyph(c, [0.0; 4]);
                }
                x += 10.0;
                Glyph(c, [x - 10.0, y, x, y + 10.0])
            })
            .collect();
        PageText { glyphs }
    }

    #[test]
    fn finds_text_across_lines_and_capitals() {
        let page = page("The Quick\nbrown fox. the quick  brown");
        assert_eq!(page.find("quick brown"), [(4, 15), (25, 37)]);
        assert_eq!(page.find("QUICK\u{a0}"), [(4, 10), (25, 31)]);
        assert_eq!(page.find("quicker"), []);
        assert_eq!(page.find(""), []);
        assert_eq!(page.find(&"x".repeat(100)), []);
    }

    #[test]
    fn the_nearest_place_is_on_the_line() {
        let page = page("abc\ndef");
        assert_eq!(page.nearest(1.0, 5.0), 0);
        assert_eq!(page.nearest(9.0, 5.0), 1);
        assert_eq!(page.nearest(500.0, 5.0), 3);
        assert_eq!(page.nearest(500.0, 24.0), 7);
        assert_eq!(page.nearest(-5.0, 900.0), 4);
        assert_eq!(PageText::default().nearest(1.0, 1.0), 0);
    }

    #[test]
    fn boxes_follow_the_lines() {
        let page = page("ab cd\nef");
        assert_eq!(
            page.boxes(1, 8),
            [[10.0, 0.0, 50.0, 10.0], [0.0, 20.0, 20.0, 30.0]]
        );
        assert!(page.boxes(3, 3).is_empty());
        assert!(page.boxes(8, 90).is_empty());
        assert!(page.boxes(90, 95).is_empty());
    }

    #[test]
    fn words_and_lines() {
        let page = page("one two\nthree");
        assert_eq!(page.word(5), (4, 7));
        assert_eq!(page.word(4), (4, 7));
        assert_eq!(page.line(5), (0, 7));
        assert_eq!(page.string(4, 10), "two\nth");
        assert_eq!(page.word(99), (8, 13));
    }
}
