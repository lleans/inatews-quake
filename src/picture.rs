//! The picture of a quake for messages and link previews: where it is, the nearest stations, and its figures.
//! 1200 x 630. The coastline and towns are Natural Earth's, the font is Inter (tools/picture-data.py).

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point, Shader,
    SpreadMode, Stroke, StrokeDash, Transform,
};
use ttf_parser::{Face, OutlineBuilder};

use crate::model::{Quake, Station};
use crate::towns::{km, nearest};
use crate::watch::{depth_text, place_name, wib_text};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 630.0;
/// Where the quake stands, right of the words.
const CENTER: (f32, f32) = (745.0, 315.0);
/// Pixels per degree: about 13 degrees across, enough to recognise the islands. Far from land it shows more.
const CLOSEST: f64 = 92.0;
const WIDEST: f64 = 34.0;
const MARGIN: f32 = 54.0;
const STATIONS: usize = 10;

static LAND: &[u8] = include_bytes!("picture/land.bin");
static REGULAR: &[u8] = include_bytes!("picture/Inter-Regular.ttf");
static BOLD: &[u8] = include_bytes!("picture/Inter-Bold.ttf");

struct Map {
    lon: f64,
    y: f64,
    scale: f64,
}

/// Mercator, in degrees.
fn mercator(lat: f64) -> f64 {
    let half = (45.0 + lat.clamp(-85.0, 85.0) / 2.0).to_radians();
    half.tan().ln().to_degrees()
}

impl Map {
    fn around(lat: f64, lon: f64) -> Self {
        let town = nearest((lat, lon)).map_or(0.0, |t| t.km / 111.0);
        Self {
            lon,
            y: mercator(lat),
            // the nearest town stays inside
            scale: (250.0 / town.max(0.1)).clamp(WIDEST, CLOSEST),
        }
    }

    fn at(&self, lat: f64, lon: f64) -> (f32, f32) {
        let x = f64::from(CENTER.0) + (lon - self.lon) * self.scale;
        let y = f64::from(CENTER.1) - (mercator(lat) - self.y) * self.scale;
        (x as f32, y as f32)
    }
}

fn color(rgb: u32, alpha: f32) -> Color {
    let part = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    Color::from_rgba(part(16), part(8), part(0), alpha).unwrap_or(Color::BLACK)
}

fn paint(rgb: u32, alpha: f32) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(color(rgb, alpha)),
        anti_alias: true,
        ..Paint::default()
    }
}

/// All land that shows. The world is repeated to both sides, for quakes at the date line.
fn coast(map: &Map) -> Option<Path> {
    let mut path = PathBuilder::new();
    let mut rest = LAND;
    let mut ring = Vec::new();
    while let Some((count, after)) = rest.split_first_chunk::<4>() {
        let (points, after) = after.split_at_checked(u32::from_le_bytes(*count) as usize * 4)?;
        rest = after;
        for turn in [-360.0, 0.0, 360.0] {
            ring.clear();
            ring.extend(points.as_chunks::<4>().0.iter().map(|&[a, b, c, d]| {
                let lon = f64::from(i16::from_le_bytes([a, b])) / 180.0;
                let lat = f64::from(i16::from_le_bytes([c, d])) / 360.0;
                map.at(lat, lon + turn)
            }));
            let shows = |low: f32, high: f32, size: f32| high > 0.0 && low < size;
            let range = |of: fn(&(f32, f32)) -> f32| {
                ring.iter()
                    .map(of)
                    .fold((f32::MAX, f32::MIN), |(low, high), v| (low.min(v), high.max(v)))
            };
            let ((left, right), (top, bottom)) = (range(|p| p.0), range(|p| p.1));
            if !(shows(left, right, WIDTH) && shows(top, bottom, HEIGHT)) {
                continue;
            }
            for (i, &(x, y)) in ring.iter().enumerate() {
                if i == 0 {
                    path.move_to(x, y)
                } else {
                    path.line_to(x, y)
                }
            }
            path.close();
        }
    }
    path.finish()
}

/// The nearest stations that show, not two on one spot and none under the words.
fn stations_around(map: &Map, quake: (f64, f64), stations: &[Station]) -> Vec<(f32, f32)> {
    let mut near: Vec<(f64, &Station)> = stations.iter().map(|s| (km(quake, (s.lat, s.lon)), s)).collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut chosen: Vec<(f32, f32)> = Vec::new();
    for (_, station) in near {
        let lon = map.lon + (station.lon - map.lon + 180.0).rem_euclid(360.0) - 180.0;
        let (x, y) = map.at(station.lat, lon);
        let free = |a: (f32, f32), room: f32| (a.0 - x).hypot(a.1 - y) > room;
        let under_words = (x < 400.0 && y < 230.0) || (x < 640.0 && y > 385.0);
        if (24.0..WIDTH - 24.0).contains(&x)
            && (24.0..HEIGHT - 24.0).contains(&y)
            && !under_words
            && free(CENTER, 26.0)
            && chosen.iter().all(|&other| free(other, 36.0))
        {
            chosen.push((x, y));
            if chosen.len() == STATIONS {
                break;
            }
        }
    }
    chosen
}

// ---- words ----

struct Glyphs {
    path: PathBuilder,
    x: f32,
    y: f32,
    scale: f32,
}

impl OutlineBuilder for Glyphs {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path
            .move_to(self.x + x * self.scale, self.y - y * self.scale);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path
            .line_to(self.x + x * self.scale, self.y - y * self.scale);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        let (s, l, t) = (self.scale, self.x, self.y);
        self.path.quad_to(l + a * s, t - b * s, l + x * s, t - y * s);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        let (s, l, t) = (self.scale, self.x, self.y);
        self.path
            .cubic_to(l + a * s, t - b * s, l + c * s, t - d * s, l + x * s, t - y * s);
    }
    fn close(&mut self) {
        self.path.close();
    }
}

struct Font {
    face: Face<'static>,
    /// Between letters, in parts of the size.
    spacing: f32,
}

impl Font {
    fn new(data: &'static [u8], spacing: f32) -> Option<Self> {
        Face::parse(data, 0).ok().map(|face| Self { face, spacing })
    }

    /// The outline of a line and its width.
    fn line(&self, text: &str, x: f32, y: f32, size: f32) -> (Option<Path>, f32) {
        let scale = size / f32::from(self.face.units_per_em());
        let mut glyphs = Glyphs {
            path: PathBuilder::new(),
            x,
            y,
            scale,
        };
        for c in text.chars() {
            // Inter's part of Unicode ends with Western Europe
            let Some(id) = self.face.glyph_index(c).or_else(|| self.face.glyph_index('?')) else {
                continue;
            };
            let _ = self.face.outline_glyph(id, &mut glyphs);
            glyphs.x +=
                f32::from(self.face.glyph_hor_advance(id).unwrap_or_default()) * scale + self.spacing * size;
        }
        let width = glyphs.x - x;
        (glyphs.path.finish(), width)
    }

    /// Smaller letters for a long line, and dots when even those do not fit. Returns where the line ends.
    fn draw(&self, on: &mut Pixmap, text: &str, at: (f32, f32), size: f32, room: f32, rgb: u32) -> f32 {
        let mut text = text.to_string();
        let mut size = size;
        let smallest = size * 0.6;
        loop {
            let (path, width) = self.line(&text, at.0, at.1, size);
            let cut = text.trim_end_matches('…').chars().count();
            if width <= room || cut < 2 {
                if let Some(path) = path {
                    on.fill_path(
                        &path,
                        &paint(rgb, 1.0),
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
                return at.0 + width;
            }
            if size > smallest {
                size = (size * room / width).clamp(smallest, size * 0.99);
            } else {
                text = text.chars().take(cut - 1).chain(['…']).collect();
            }
        }
    }
}

// ---- the picture ----

pub fn draw(quake: &Quake, stations: &[Station]) -> Option<Vec<u8>> {
    let map = Map::around(quake.lat, quake.lon);
    let mut on = Pixmap::new(WIDTH as u32, HEIGHT as u32)?;
    let plain = Transform::identity();
    on.fill(color(0x05_05_06, 1.0));
    if let Some(coast) = coast(&map) {
        on.fill_path(&coast, &paint(0x30_32_38, 1.0), FillRule::EvenOdd, plain, None);
        let line = Stroke {
            width: 1.2,
            ..Stroke::default()
        };
        on.stroke_path(&coast, &paint(0x54_56_5e, 1.0), &line, plain, None);
    }
    // darker behind the words
    let stops = [(0.0, 0.8), (0.3, 0.62), (0.56, 0.0)].map(|(at, a)| GradientStop::new(at, color(0, a)));
    let mut shade = PathBuilder::new();
    shade.move_to(0.0, 0.0);
    shade.line_to(WIDTH, 0.0);
    shade.line_to(WIDTH, HEIGHT);
    shade.line_to(0.0, HEIGHT);
    shade.close();
    let across = Point::from_xy(WIDTH, 0.0);
    let gradient = LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        across,
        stops.to_vec(),
        SpreadMode::Pad,
        plain,
    )?;
    let dark = Paint {
        shader: gradient,
        ..Paint::default()
    };
    on.fill_path(&shade.finish()?, &dark, FillRule::Winding, plain, None);

    let points = stations_around(&map, (quake.lat, quake.lon), stations);
    let dashes = Stroke {
        width: 2.0,
        line_cap: LineCap::Round,
        dash: StrokeDash::new(vec![2.0, 7.0], 0.0),
        ..Stroke::default()
    };
    for &(x, y) in &points {
        let mut line = PathBuilder::new();
        line.move_to(CENTER.0, CENTER.1);
        line.line_to(x, y);
        on.stroke_path(&line.finish()?, &paint(0xe4_e4_e7, 0.65), &dashes, plain, None);
    }
    let edge = Stroke {
        width: 2.5,
        ..Stroke::default()
    };
    for &(x, y) in &points {
        let mut mark = PathBuilder::new();
        for corner in 0..6u8 {
            let (sin, cos) = (f32::from(corner) * std::f32::consts::FRAC_PI_3).sin_cos();
            let (a, b) = (x + 6.0 * sin, y + 6.0 * cos);
            if corner == 0 {
                mark.move_to(a, b)
            } else {
                mark.line_to(a, b)
            }
        }
        mark.close();
        let mark = mark.finish()?;
        on.fill_path(&mark, &paint(0x0b_0b_0d, 1.0), FillRule::Winding, plain, None);
        on.stroke_path(&mark, &paint(0xe4_e4_e7, 1.0), &edge, plain, None);
    }
    let dot = PathBuilder::from_circle(CENTER.0, CENTER.1, 14.0)?;
    on.fill_path(&dot, &paint(0xf5_c6_6b, 1.0), FillRule::Winding, plain, None);
    on.stroke_path(
        &dot,
        &paint(0xff_ff_ff, 1.0),
        &Stroke {
            width: 4.0,
            ..Stroke::default()
        },
        plain,
        None,
    );

    let (regular, bold, tight) = (
        Font::new(REGULAR, 0.0)?,
        Font::new(BOLD, -0.02)?,
        Font::new(BOLD, -0.045)?,
    );
    let mag = quake.mag.map_or_else(|| "?".into(), |m| format!("{m:.1}"));
    let after = regular.draw(&mut on, "M", (MARGIN, 190.0), 80.0, 200.0, 0xa1_a1_aa);
    tight.draw(&mut on, &mag, (after + 4.0, 190.0), 180.0, 400.0, 0xff_ff_ff);
    let distance = nearest((quake.lat, quake.lon))
        .map(|t| t.text())
        .unwrap_or_default();
    let mut depth = depth_text(quake.depth);
    if let Some(first) = depth.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    bold.draw(
        &mut on,
        &place_name(quake),
        (MARGIN, 456.0),
        54.0,
        580.0,
        0xff_ff_ff,
    );
    regular.draw(&mut on, &distance, (MARGIN, 503.0), 30.0, 580.0, 0xe4_e4_e7);
    regular.draw(
        &mut on,
        &wib_text(quake.time),
        (MARGIN, 544.0),
        30.0,
        580.0,
        0xb4_b4_bb,
    );
    regular.draw(&mut on, &depth, (MARGIN, 585.0), 30.0, 580.0, 0xb4_b4_bb);
    on.encode_png().ok()
}

#[cfg(test)]
mod tests;
