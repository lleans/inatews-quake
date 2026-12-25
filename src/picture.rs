//! The picture of a quake for messages and link previews: where it is, the nearest stations, and its figures. For a
//! tsunami also how high the sea may rise, from BMKG's model, when the first wave comes, by our own calculation, and
//! what was measured.
//! 1200 x 630. The coastline and towns are Natural Earth's, the font is Inter (tools/picture-data.py).

use std::f32::consts::TAU;

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder, Pixmap,
    Point, PremultipliedColorU8, Rect, Shader, SpreadMode, Stroke, StrokeDash, Transform,
};
use ttf_parser::{Face, OutlineBuilder};

use crate::model::{Quake, Station, TsunamiGauge};
use crate::time::{DAY, HOUR, Ms};
use crate::towns::{km, nearest};
use crate::travel::{Arrival, LAST_LINE, LINE_EVERY};
use crate::watch::{depth_text, place_name, wib_text};
use crate::water::{self, HALF, Sea, THREE};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 630.0;
/// Where the quake stands, right of the words.
const CENTER: (f32, f32) = (745.0, 315.0);
/// Pixels per degree: about 13 degrees across, enough to recognise the islands. Far from land it shows more.
const CLOSEST: f64 = 92.0;
const WIDEST: f64 = 34.0;
const MARGIN: f32 = 54.0;
const STATIONS: usize = 10;
/// With a sea to show: where its middle goes, the scale, and how far the quake may then be from there in pixels.
const SEA_CENTER: (f32, f32) = (790.0, 315.0);
const SEA_SCALE: (f64, f64) = (48.0, 74.0);
const SEA_SHIFT: (f64, f64) = (140.0, 90.0);
/// Measured heights with a figure. The others are only dots.
const FIGURES: usize = 5;
/// A colour and how solid it is.
type Ink = (u32, f32);
/// The sea's colours from one value to another. The first is BMKG's palest, getting solid; the first two are its lowest
/// class.
const BANDS: [(f32, f32, Ink, Ink); 4] = [
    (0.0, 1.0, (0x17_54_8c, 0.0), (0x1d_62_a3, 0.85)),
    (1.0, HALF, (0x1d_62_a3, 0.85), (0x2b_7c_c8, 0.92)),
    (HALF, THREE, (0x48_a4_f5, 0.95), (0x8f_cb_ff, 0.97)),
    (THREE, 4.0, (0xdf_f0_ff, 1.0), (0xdf_f0_ff, 1.0)),
];
const DEEP: [f32; 3] = [5.0, 5.0, 6.0];
const LAND_COLOR: (u8, u8, u8) = (0x30, 0x32, 0x38);

/// What a tsunami adds to the picture.
pub struct Wave<'a> {
    pub title: &'a str,
    /// BMKG's number of the warning, as "PD-2".
    pub number: Option<&'a str>,
    /// None when BMKG's map is not there or cannot be read.
    pub sea: Option<Sea>,
    /// Drawn only over a sea.
    pub arrival: Option<Arrival>,
    /// Highest first.
    pub gauges: &'a [TsunamiGauge],
}

static LAND: &[u8] = include_bytes!("picture/land.bin");
static REGULAR: &[u8] = include_bytes!("picture/Inter-Regular.ttf");
static BOLD: &[u8] = include_bytes!("picture/Inter-Bold.ttf");

struct Map {
    center: (f32, f32),
    lon: f64,
    y: f64,
    scale: f64,
    /// A close-up of BMKG's reaches the picture's top, right and bottom.
    filled: bool,
}

fn latitude(mercator: f64) -> f64 {
    mercator.to_radians().exp().atan().to_degrees() * 2.0 - 90.0
}

/// Mercator, in degrees.
pub fn mercator(lat: f64) -> f64 {
    let half = (45.0 + lat.clamp(-85.0, 85.0) / 2.0).to_radians();
    half.tan().ln().to_degrees()
}

impl Map {
    fn around(lat: f64, lon: f64) -> Self {
        let town = nearest((lat, lon)).map_or(0.0, |t| t.km / 111.0);
        Self {
            center: CENTER,
            lon,
            y: mercator(lat),
            // the nearest town stays inside
            scale: (250.0 / town.max(0.1)).clamp(WIDEST, CLOSEST),
            filled: false,
        }
    }

    /// Shows most of the sea that rises, and the quake.
    fn of_sea(sea: &Sea, lat: f64, lon: f64) -> Option<Self> {
        if sea.cut && sea.around.is_none() {
            // The sea goes on where BMKG's map ends, and nobody says how. A close-up is drawn so large that its ends
            // are those of the picture, else it would look like a square of water.
            let (top, right, bottom) = water::ENDS;
            let larger = f64::from(HEIGHT) / (bottom - top);
            let filled = Self {
                center: (WIDTH, 0.0),
                lon: sea.west + right / sea.per_degree,
                y: sea.top - top / sea.per_degree,
                scale: sea.per_degree * larger,
                filled: true,
            };
            let (x, y) = filled.near(lat, lon);
            if filled.scale > SEA_SCALE.1 && !under_words(x, y) {
                return Some(filled);
            }
        }
        let sea = sea.around.as_deref().unwrap_or(sea);
        let (mut xs, mut ys) = [0.85, 0.12].into_iter().find_map(|least| {
            let places = (0..water::WIDTH * water::HEIGHT).filter(|&p| sea.value(p) > least);
            let (xs, ys): (Vec<_>, Vec<_>) = places.map(|p| (p % water::WIDTH, p / water::WIDTH)).unzip();
            (!xs.is_empty()).then_some((xs, ys))
        })?;
        // a few far away places do not count
        let range = |all: &mut Vec<usize>| {
            all.sort_unstable();
            let part = |hundredths: usize| all.get(all.len() * hundredths / 100).map(|&v| v as f64);
            Some((part(6)? / sea.per_degree, part(94)? / sea.per_degree))
        };
        let ((left, right), (top, bottom)) = (range(&mut xs)?, range(&mut ys)?);
        let fits = (640.0 / (right - left).max(0.1)).min(460.0 / (bottom - top).max(0.1));
        let scale = fits.clamp(SEA_SCALE.0, SEA_SCALE.1);
        // the picture may count its degrees on over the date line
        let lon = sea.west + (lon - sea.west).rem_euclid(360.0);
        let near =
            |middle: f64, quake: f64, most: f64| middle.clamp(quake - most / scale, quake + most / scale);
        Some(Self {
            center: SEA_CENTER,
            lon: near(sea.west + f64::midpoint(left, right), lon, SEA_SHIFT.0),
            y: near(sea.top - f64::midpoint(top, bottom), mercator(lat), SEA_SHIFT.1),
            scale,
            filled: false,
        })
    }

    /// Where a place is, on the side of the date line that is nearer.
    fn near(&self, lat: f64, lon: f64) -> (f32, f32) {
        self.at(lat, self.lon + (lon - self.lon + 180.0).rem_euclid(360.0) - 180.0)
    }

    fn at(&self, lat: f64, lon: f64) -> (f32, f32) {
        let x = f64::from(self.center.0) + (lon - self.lon) * self.scale;
        let y = f64::from(self.center.1) - (mercator(lat) - self.y) * self.scale;
        (x as f32, y as f32)
    }
}

/// Where a tsunami's picture has its words.
fn under_words(x: f32, y: f32) -> bool {
    (x < 430.0 && y < 230.0) || (x < 640.0 && y > 370.0)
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
        let (x, y) = map.near(station.lat, station.lon);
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

// ---- a tsunami ----

/// The weights of four neighbours in a smooth curve through them.
fn weights(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        (1.0 - t).powi(3) / 6.0,
        (3.0 * t3 - 6.0 * t2 + 4.0) / 6.0,
        (-3.0 * t3 + 3.0 * t2 + 3.0 * t + 1.0) / 6.0,
        t3 / 6.0,
    ]
}

/// The sea's colour at a value, on the deep; `edge` is how much the value changes within a pixel, `solid` how
/// strongly it is drawn. Within a class the colour slides, as BMKG's does; at a class's limit it changes at once.
fn sea_color(value: f32, edge: f32, solid: f32) -> [f32; 3] {
    let mut color = DEEP;
    for (from, to, start, end) in BANDS {
        let t = ((value - from + edge) / (2.0 * edge)).clamp(0.0, 1.0);
        let along = ((value - from) / (to - from)).clamp(0.0, 1.0);
        let alpha = (start.1 + (end.1 - start.1) * along) * solid;
        for ((c, deep), shift) in color.iter_mut().zip(DEEP).zip([16, 8, 0]) {
            let part = |rgb: u32| ((rgb >> shift) & 0xff) as f32;
            let own = part(start.0) + (part(end.0) - part(start.0)) * along;
            *c += (deep + (own - deep) * alpha - *c) * t * t * (3.0 - 2.0 * t);
        }
    }
    color
}

fn smooth(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Coarse cells laid on the picture. For each of its columns and rows: the first of the four cells around it, and their
/// weights in a smooth curve.
struct Laid {
    width: usize,
    across: Vec<Option<(usize, [f32; 4])>>,
    down: Vec<Option<(usize, [f32; 4])>>,
}

impl Laid {
    /// `column` and `row` tell the cell, counted from the middle of the first, from degrees right of the picture's
    /// middle and above it, those in Mercator's.
    fn new(
        map: &Map,
        (width, height): (usize, usize),
        column: impl Fn(f64) -> f64,
        row: impl Fn(f64) -> f64,
    ) -> Self {
        let four = |place: f64, cells: usize| {
            let first = place.floor();
            let inside = first >= 1.0 && first < cells as f64 - 2.0;
            inside.then(|| (first as usize - 1, weights((place - first) as f32)))
        };
        let degrees = |at: u16, center: f32| (f64::from(at) + 0.5 - f64::from(center)) / map.scale;
        Self {
            width,
            across: (0..WIDTH as u16)
                .map(|x| four(column(degrees(x, map.center.0)), width))
                .collect(),
            down: (0..HEIGHT as u16)
                .map(|y| four(row(-degrees(y, map.center.1)), height))
                .collect(),
        }
    }

    fn sea(map: &Map, sea: &Sea) -> Self {
        // counted on over the date line, or not: whichever side lies nearer
        let half = water::WIDTH as f64 / sea.per_degree / 2.0;
        let lon = (map.lon - sea.west - half + 180.0).rem_euclid(360.0) - 180.0 + half;
        Self::new(
            map,
            (water::WIDTH, water::HEIGHT),
            |right| (lon + right) * sea.per_degree - 0.5,
            |above| (sea.top - map.y - above) * sea.per_degree - 0.5,
        )
    }

    fn arrival(map: &Map, arrival: &Arrival) -> Self {
        let lon = (map.lon - arrival.west).rem_euclid(360.0);
        Self::new(
            map,
            (arrival.width, arrival.height),
            |right| (lon + right) / arrival.step,
            |above| (arrival.north - latitude(map.y + above)) / arrival.step,
        )
    }

    /// One line of the picture, 0 beyond the cells.
    fn line(&self, y: usize, cells: &[f32]) -> Vec<f32> {
        let Some(Some((first, by))) = self.down.get(y) else {
            return vec![0.0; self.across.len()];
        };
        let row: Vec<f32> = (0..self.width)
            .map(|x| {
                let column = by.iter().enumerate();
                column
                    .map(|(n, w)| w * cells.get((first + n) * self.width + x).unwrap_or(&0.0))
                    .sum()
            })
            .collect();
        let sum = |(first, by): &(usize, [f32; 4])| {
            let four = row.get(*first..first + 4).unwrap_or_default();
            four.iter().zip(by).map(|(v, w)| v * w).sum()
        };
        self.across
            .iter()
            .map(|place| place.as_ref().map_or(0.0, sum))
            .collect()
    }

    /// The sea's value along one line of the picture, and how strongly it is drawn.
    fn level(&self, y: usize, sea: &Sea, fade: &[f32]) -> Vec<(f32, f32)> {
        let [values, cover, fade] = [&sea.values, &sea.cover, fade].map(|of| self.line(y, of));
        let all = values.into_iter().zip(cover).zip(fade);
        all.map(|((value, cover), fade)| {
            let value = if cover > 0.02 { value / cover } else { 0.0 };
            (value, ((cover - 0.5) / 0.42).clamp(0.0, 1.0) * fade)
        })
        .collect()
    }
}

/// The lines of arrival keep to the sea that BMKG's model has rise, and fade with its colour: from the first of these
/// values to the second. And with time, to LATE of their strength between these minutes. As on the website.
const RISING: (f32, f32) = (0.05, 0.6);
const TIRING: (f32, f32) = (60.0, 540.0);
const LATE: f32 = 0.35;

/// How strongly the lines are drawn there, by the pixels of the picture: for their names.
struct Lined(Vec<f32>);

impl Lined {
    fn at(&self, x: f32, y: f32) -> f32 {
        let inside = (0.0..WIDTH).contains(&x) && (0.0..HEIGHT).contains(&y);
        let place = inside.then(|| y as usize * WIDTH as usize + x as usize);
        place.and_then(|p| self.0.get(p)).copied().unwrap_or(0.0)
    }
}

/// Draws BMKG's coarse pixels as a smooth sea, with sharp edges at the limits of the classes; a map that is cut off
/// goes on in the wider one around it. Over it the lines of arrival.
fn paint_sea(on: &mut Pixmap, map: &Map, sea: &Sea, arrival: Option<&Arrival>) -> Lined {
    let own = Laid::sea(map, sea);
    let filling = map.filled.then(|| sea.fade_to_the_left());
    let fade = filling.as_ref().unwrap_or(&sea.fade);
    let wider = sea.around.as_deref().map(|sea| (Laid::sea(map, sea), sea));
    let waves = arrival.map(|arrival| (Laid::arrival(map, arrival), arrival));
    let mut lined = Lined(vec![0.0; WIDTH as usize * HEIGHT as usize]);
    let mut above = vec![(0.0f32, 0.0f32); WIDTH as usize];
    let rows = on.pixels_mut().as_chunks_mut::<{ WIDTH as usize }>().0.iter_mut();
    let rows = rows.zip(lined.0.as_chunks_mut::<{ WIDTH as usize }>().0);
    for (y, (row, lined)) in rows.enumerate() {
        let mut levels = own.level(y, sea, fade);
        if let Some((laid, sea)) = &wider {
            for (near, far) in levels.iter_mut().zip(laid.level(y, sea, &sea.fade)) {
                let solid = near.1 + (1.0 - near.1) * far.1;
                let value = far.0 + (near.0 - far.0) * near.1 / solid.max(1e-4);
                *near = (value, solid);
            }
        }
        let times: Vec<(f32, f32)> = waves.as_ref().map_or_else(Vec::new, |(laid, arrival)| {
            let [minutes, cover] = [&arrival.minutes, &arrival.cover].map(|of| laid.line(y, of));
            let known = minutes.into_iter().zip(cover);
            known
                .map(|(time, cover)| (time / cover.max(1e-3), cover))
                .collect()
        });
        let mut left = (0.0, 0.0);
        let pixels = row.iter_mut().zip(lined).zip(levels).zip(&mut above);
        for (x, (((pixel, lined), (value, solid)), above)) in pixels.enumerate() {
            let (time, known) = times.get(x).copied().unwrap_or_default();
            let change = |here: f32, left: f32, above: f32| (here - left).abs() + (here - above).abs();
            // as wide as one pixel, so that the edges are neither jagged nor soft
            let edge = (change(value, left.0, above.0) * 0.75).max(1e-4);
            let slope = change(time, left.1, above.1).max(1e-3);
            left = (value, time);
            *above = left;
            if solid == 0.0 {
                continue;
            }
            let mut color = sea_color(value, edge, solid);
            if known > 0.0 && time <= LAST_LINE + 1.0 {
                let tired = 1.0 - (1.0 - LATE) * smooth(TIRING.0, TIRING.1, time);
                *lined = smooth(RISING.0, RISING.1, value) * solid * tired * smooth(0.02, 0.9, known);
                let line = |every: f32, width: f32| {
                    let away = (time - every * (time / every).round()).abs() / slope;
                    // thinner where they crowd, as along a shallow coast
                    let room = smooth(20.0, 56.0, every / slope);
                    if time < every / 2.0 {
                        0.0
                    } else {
                        (1.0 - smooth(width, width + 1.2, away)) * room
                    }
                };
                let white = (0.75 * line(2.0 * LINE_EVERY, 0.8)).max(0.45 * line(LINE_EVERY, 0.4)) * *lined;
                color = color.map(|c| c + (255.0 - c) * white);
            }
            let [r, g, b] = color;
            if let Some(new) = PremultipliedColorU8::from_rgba(r as u8, g as u8, b as u8, 255) {
                *pixel = new;
            }
        }
    }
    lined
}

/// The name of a line of arrival, to be written along it.
struct Name {
    minutes: f32,
    at: (f32, f32),
    turn: f32,
    strength: f32,
}

const NAME_SIZE: f32 = 21.0;

fn name_text(minutes: f32) -> String {
    match minutes as u32 {
        minutes if minutes % 60 == 0 => format!("≈ {} h", minutes / 60),
        minutes => format!("≈ {minutes} min"),
    }
}

/// Places along a name, for whatever must not lie below it.
fn along(name: &Name, wide: f32) -> impl Iterator<Item = (f32, f32)> {
    let ((x, y), (sin, cos)) = (name.at, name.turn.to_radians().sin_cos());
    (-3..=3i8).map(move |n| {
        let away = f32::from(n) / 6.0 * wide;
        (x + away * cos, y + away * sin)
    })
}

/// The names that lie on open, rising sea. `on` shows sea and land, and nothing else yet.
fn names(on: &Pixmap, map: &Map, arrival: &Arrival, lined: &Lined, regular: &Font) -> Vec<Name> {
    let is_land = |x: f32, y: f32| {
        on.pixel(x as u32, y as u32)
            .is_none_or(|p| (p.red(), p.green(), p.blue()) == LAND_COLOR)
    };
    let named = arrival.marks.iter().map(|mark| {
        let at = map.near(mark.lat, mark.lon);
        Name {
            minutes: mark.minutes,
            at,
            turn: mark.turn as f32,
            strength: lined.at(at.0, at.1),
        }
    });
    named
        .filter(|name| {
            let wide = regular.line(&name_text(name.minutes), 0.0, 0.0, NAME_SIZE).1 + 12.0;
            let mut places = along(name, wide);
            name.strength > 0.15 && places.all(|(x, y)| !is_land(x, y - 9.0) && !is_land(x, y + 9.0))
        })
        .collect()
}

/// Writes one name on each line, near that of the line before, clear of the words and of what is `taken`.
fn draw_names(on: &mut Pixmap, names: &[Name], taken: &[[f32; 4]], regular: &Font) {
    let mut last: Option<(f32, f32)> = None;
    let mut minutes: Vec<u32> = names.iter().map(|name| name.minutes as u32).collect();
    minutes.sort_unstable();
    minutes.dedup();
    for of in minutes {
        let text = name_text(of as f32);
        let wide = regular.line(&text, 0.0, 0.0, NAME_SIZE).1;
        let free = |name: &&Name| {
            along(name, wide).all(|(x, y)| {
                let words = x < 440.0 || under_words(x - 30.0, y + 20.0);
                !words
                    && (20.0..HEIGHT - 20.0).contains(&y)
                    && (20.0..WIDTH - 20.0).contains(&x)
                    && taken
                        .iter()
                        .all(|[l, t, r, b]| x < l - 13.0 || x > r + 13.0 || y < t - 13.0 || y > b + 13.0)
            })
        };
        let cost = |name: &Name| {
            let away = last.map_or(0.0, |(x, y)| (name.at.0 - x).hypot(name.at.1 - y));
            away / 300.0 - name.strength
        };
        let same = names.iter().filter(|name| name.minutes as u32 == of);
        let Some(name) = same.filter(free).min_by(|a, b| cost(a).total_cmp(&cost(b))) else {
            continue;
        };
        last = Some(name.at);
        let turned = Transform::from_rotate(name.turn).post_translate(name.at.0, name.at.1);
        let path = regular.line(&text, -wide / 2.0, NAME_SIZE * 0.36, NAME_SIZE).0;
        if let Some(path) = path.and_then(|path| path.transform(turned)) {
            // the line itself stops at its name: there the colour is that of the sea beside it
            let (sin, cos) = name.turn.to_radians().sin_cos();
            let beside = [-20.0, -15.0, 15.0, 20.0]
                .into_iter()
                .filter_map(|n| on.pixel((name.at.0 + n * sin) as u32, (name.at.1 - n * cos) as u32));
            // the least red is neither land nor another line
            let sea = beside
                .min_by_key(|p| p.red())
                .map_or(0, |p| u32::from_be_bytes([0, p.red(), p.green(), p.blue()]));
            let halo = Stroke {
                width: 9.0,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            on.stroke_path(&path, &paint(sea, 1.0), &halo, Transform::identity(), None);
            on.fill_path(
                &path,
                &paint(0xff_ff_ff, name.strength.clamp(0.6, 1.0)),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// How much blue a line to a station may cross, 1 for all of it in full colour: a little, or the faintest all along.
/// The first three stations are exempt.
const WET: f32 = 0.3;

/// Three stations, well spread around the quake, whose lines cross as little of the rising sea as possible, and then
/// more whose lines stay clear of it. `on` already shows sea and land.
fn stations_by_the_sea(on: &Pixmap, map: &Map, quake: (f32, f32), stations: &[Station]) -> Vec<(f32, f32)> {
    let blue = |x: f32, y: f32| {
        on.pixel(x as u32, y as u32).map_or(0.0, |p| {
            ((f32::from(p.blue()) - f32::from(p.red()) - 12.0) / 100.0).clamp(0.0, 1.5)
        })
    };
    struct Near {
        cost: f32,
        at: (f32, f32),
        turn: f32,
        wet: f32,
    }
    let mut near: Vec<Near> = stations
        .iter()
        .map(|s| map.near(s.lat, s.lon))
        .filter_map(|(x, y)| {
            let (dx, dy) = (x - quake.0, y - quake.1);
            let far = dx.hypot(dy);
            let shows =
                (40.0..WIDTH - 40.0).contains(&x) && (40.0..HEIGHT - 40.0).contains(&y) && !under_words(x, y);
            if !shows || !(70.0..340.0).contains(&far) {
                return None;
            }
            let wet = (1..=40u8)
                .map(|n| f32::from(n) / 40.0)
                .map(|t| blue(quake.0 + dx * t, quake.1 + dy * t));
            let wet = wet.sum::<f32>() / 40.0;
            let cost =
                wet * far / 22.0 + (far - 150.0).abs() / 170.0 + if blue(x, y) > 0.0 { 0.8 } else { 0.0 };
            Some(Near {
                cost,
                at: (x, y),
                turn: dy.atan2(dx),
                wet,
            })
        })
        .collect();
    near.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    near.truncate(40);
    let mut best: Option<(f32, [&Near; 3])> = None;
    for (i, a) in near.iter().enumerate() {
        for (j, b) in near.iter().enumerate().skip(i + 1) {
            for c in near.iter().skip(j + 1) {
                let mut turns = [a.turn, b.turn, c.turn];
                turns.sort_by(f32::total_cmp);
                let [first, second, third] = turns;
                let gaps = [second - first, third - second, first + TAU - third];
                let (least, most) = gaps
                    .iter()
                    .fold((f32::MAX, 0.0f32), |(l, m), &g| (l.min(g), m.max(g)));
                let cost = a.cost + b.cost + c.cost + (most - 3.3).max(0.0) * 2.5;
                if least >= 0.7 && best.is_none_or(|(so_far, _)| cost < so_far) {
                    best = Some((cost, [a, b, c]));
                }
            }
        }
    }
    let mut chosen: Vec<&Near> = best.map_or_else(Vec::new, |(_, three)| three.to_vec());
    for station in &near {
        // where they all lie to one side there is no triangle, and the first three are simply the best
        if station.wet > WET && chosen.len() >= 3 {
            continue;
        }
        let apart = |other: &&Near| {
            let turn = (station.turn - other.turn).rem_euclid(TAU);
            turn.min(TAU - turn) > 0.16 && (station.at.0 - other.at.0).hypot(station.at.1 - other.at.1) > 36.0
        };
        if chosen.len() < STATIONS && chosen.iter().all(apart) {
            chosen.push(station);
        }
    }
    chosen.into_iter().map(|s| s.at).collect()
}

// ---- the quakes before it ----

/// How far back they go.
pub const BEFORE: Ms = 3 * DAY;
/// The older, the fainter, in the steps of the website's map (`web/app/lib/age.ts`).
const AGES: [(Ms, f32); 3] = [(HOUR, 0.95), (DAY, 0.65), (BEFORE, 0.42)];

/// A dot grows with the magnitude, exactly as on the website's map (`radius` in quakeMap.ts), also the one
/// that the picture is about.
fn dot_size(mag: Option<f64>) -> f32 {
    (3.0 + mag.unwrap_or(0.0).max(0.0).powf(1.6) * 0.62) as f32
}

/// Draws them as small dots, coloured by depth as on the website.
fn draw_before(on: &mut Pixmap, map: &Map, quake: &Quake, before: &[Quake]) {
    let mut shown: Vec<(&Quake, (f32, f32))> = before
        .iter()
        .map(|q| (q, map.near(q.lat, q.lon)))
        .filter(|(_, (x, y))| (0.0..WIDTH).contains(x) && (0.0..HEIGHT).contains(y))
        .collect();
    // the newest on top
    shown.sort_by_key(|(q, _)| q.time);
    for (q, (x, y)) in &shown {
        let strength = AGES
            .iter()
            .find(|(until, _)| quake.time - q.time < *until)
            .map_or(0.0, |(_, strength)| *strength);
        let rgb = match q.depth.unwrap_or(0.0) {
            d if d < 70.0 => 0xff_cb_70,
            d if d <= 300.0 => 0xc3_83_23,
            _ => 0x7a_4c_17,
        };
        if let Some(dot) = PathBuilder::from_circle(*x, *y, dot_size(q.mag)) {
            on.fill_path(
                &dot,
                &paint(rgb, strength),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

fn rounded(x: f32, y: f32, width: f32, height: f32, r: f32) -> Option<Path> {
    // how far a curve's handles stand from the corner to look round
    let k = r * 0.448;
    let (right, bottom) = (x + width, y + height);
    let mut path = PathBuilder::new();
    path.move_to(x + r, y);
    path.line_to(right - r, y);
    path.cubic_to(right - k, y, right, y + k, right, y + r);
    path.line_to(right, bottom - r);
    path.cubic_to(right, bottom - k, right - k, bottom, right - r, bottom);
    path.line_to(x + r, bottom);
    path.cubic_to(x + k, bottom, x, bottom - k, x, bottom - r);
    path.line_to(x, y + r);
    path.cubic_to(x, y + k, x + k, y, x + r, y);
    path.close();
    path.finish()
}

/// The measured heights: a dot each, and figures beside the highest, where there is room. Returns what they cover.
fn draw_gauges(
    on: &mut Pixmap,
    map: &Map,
    quake: (f32, f32),
    gauges: &[TsunamiGauge],
    bold: &Font,
) -> Vec<[f32; 4]> {
    let plain = Transform::identity();
    let around = |(x, y): (f32, f32), r: f32| [x - r, y - r, x + r, y + r];
    let places: Vec<(f32, f32)> = gauges.iter().map(|g| map.near(g.lat, g.lon)).collect();
    let mut taken = vec![around(quake, 24.0)];
    taken.extend(places.iter().map(|&at| around(at, 8.0)));
    for &(x, y) in &places {
        if let Some(dot) = PathBuilder::from_circle(x, y, 6.0) {
            on.fill_path(&dot, &paint(0xff_ff_ff, 1.0), FillRule::Winding, plain, None);
        }
    }
    for (gauge, &(x, y)) in gauges.iter().zip(&places).take(FIGURES) {
        let text = format!("{:.2} m", gauge.height);
        let wide = bold.line(&text, 0.0, 0.0, 21.0).1;
        let half = wide / 2.0 + 8.0;
        let free = [
            (x + 11.0, y - 17.0),
            (x - wide - 27.0, y - 17.0),
            (x - half, y + 13.0),
            (x - half, y - 47.0),
            (x + 6.0, y + 11.0),
            (x - wide - 22.0, y + 11.0),
            (x - 6.0, y - 52.0),
            (x + 4.0, y - 52.0),
            (x + 4.0, y - 64.0),
        ]
        .into_iter()
        .map(|(left, top)| [left, top, left + wide + 16.0, top + 34.0])
        .find(|[left, top, right, bottom]| {
            *left > 400.0
                && *top > 10.0
                && *right < WIDTH - 10.0
                && *bottom < HEIGHT - 10.0
                && !under_words(*left, *bottom)
                && taken
                    .iter()
                    .all(|[l, t, r, b]| right < l || left > r || bottom < t || top > b)
        });
        let Some(place) = free else { continue };
        taken.push(place);
        let [left, top, ..] = place;
        if let Some(chip) = rounded(left, top, wide + 16.0, 34.0, 10.0) {
            on.fill_path(&chip, &paint(0xff_ff_ff, 1.0), FillRule::Winding, plain, None);
            bold.draw(on, &text, (left + 8.0, top + 24.5), 21.0, 400.0, 0x0b_0b_0d);
        }
    }
    taken
}

/// Darkens the whole picture along a line from `from` to `to`.
fn shade(on: &mut Pixmap, from: (f32, f32), to: (f32, f32), stops: &[(f32, f32)]) -> Option<()> {
    let gradient = LinearGradient::new(
        Point::from_xy(from.0, from.1),
        Point::from_xy(to.0, to.1),
        stops
            .iter()
            .map(|&(at, a)| GradientStop::new(at, color(0, a)))
            .collect(),
        SpreadMode::Pad,
        Transform::identity(),
    )?;
    let dark = Paint {
        shader: gradient,
        ..Paint::default()
    };
    on.fill_rect(
        Rect::from_xywh(0.0, 0.0, WIDTH, HEIGHT)?,
        &dark,
        Transform::identity(),
        None,
    );
    Some(())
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

/// `ours`: the stations are all there are, and those near the quake are our own choice. Otherwise BMKG has named them.
pub fn draw(
    quake: &Quake,
    before: &[Quake],
    stations: &[Station],
    ours: bool,
    wave: Option<&Wave>,
) -> Option<Vec<u8>> {
    let sea = wave.and_then(|w| w.sea.as_ref());
    let (map, sea) = sea
        .and_then(|sea| Some((Map::of_sea(sea, quake.lat, quake.lon)?, Some(sea))))
        .unwrap_or_else(|| (Map::around(quake.lat, quake.lon), None));
    let gauges = wave.map_or(&[][..], |w| w.gauges);
    let at = map.near(quake.lat, quake.lon);
    let (regular, bold, tight) = (
        Font::new(REGULAR, 0.0)?,
        Font::new(BOLD, -0.02)?,
        Font::new(BOLD, -0.045)?,
    );
    let plain = Transform::identity();
    let ground = |arrival: Option<&Arrival>| {
        let mut on = Pixmap::new(WIDTH as u32, HEIGHT as u32)?;
        on.fill(color(0x05_05_06, 1.0));
        let lined = sea.map(|sea| paint_sea(&mut on, &map, sea, arrival));
        if let Some(coast) = coast(&map) {
            let (r, g, b) = LAND_COLOR;
            let land = paint(u32::from_be_bytes([0, r, g, b]), 1.0);
            on.fill_path(&coast, &land, FillRule::EvenOdd, plain, None);
            let line = Stroke {
                width: 1.2,
                ..Stroke::default()
            };
            on.stroke_path(&coast, &paint(0x54_56_5e, 1.0), &line, plain, None);
        }
        let named = match arrival.zip(lined) {
            Some((arrival, lined)) => names(&on, &map, arrival, &lined, &regular),
            None => Vec::new(),
        };
        Some((on, named))
    };
    let arrival = wave.and_then(|w| w.arrival.as_ref());
    let (mut on, mut named) = ground(arrival)?;
    if arrival.is_some() && named.is_empty() {
        // lines without a time would say nothing
        (on, named) = ground(None)?;
    }
    // a tsunami's picture has enough to say
    if wave.is_none() {
        draw_before(&mut on, &map, quake, before);
    }
    let points = match sea {
        Some(_) if gauges.is_empty() => stations_by_the_sea(&on, &map, at, stations),
        // the measured heights say more, and there is no room for both
        Some(_) => Vec::new(),
        None => stations_around(&map, (quake.lat, quake.lon), stations),
    };
    // darker behind the words
    let across = match sea {
        Some(_) => [(0.0, 0.8), (0.26, 0.6), (0.58, 0.0)],
        None => [(0.0, 0.8), (0.3, 0.62), (0.56, 0.0)],
    };
    shade(&mut on, (0.0, 0.0), (WIDTH, 0.0), &across)?;

    let dashes = Stroke {
        width: 2.0,
        line_cap: LineCap::Round,
        dash: StrokeDash::new(vec![2.0, 7.0], 0.0),
        ..Stroke::default()
    };
    for &(x, y) in &points {
        let mut line = PathBuilder::new();
        line.move_to(at.0, at.1);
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
    let size = dot_size(quake.mag);
    let dot = PathBuilder::from_circle(at.0, at.1, size)?;
    // around it, so that the ring takes nothing from its size
    let ring = PathBuilder::from_circle(at.0, at.1, size + 1.5)?;
    on.fill_path(&dot, &paint(0xf5_c6_6b, 1.0), FillRule::Winding, plain, None);
    on.stroke_path(
        &ring,
        &paint(0xff_ff_ff, 1.0),
        &Stroke {
            width: 3.0,
            ..Stroke::default()
        },
        plain,
        None,
    );

    if sea.is_some() {
        let mut taken = draw_gauges(&mut on, &map, at, gauges, &bold);
        for &(x, y) in &points {
            // the station, and the dotted line to it
            taken.push([x - 9.0, y - 9.0, x + 9.0, y + 9.0]);
            taken.extend((1..12u8).map(|n| f32::from(n) / 12.0).map(|t| {
                let (x, y) = (at.0 + (x - at.0) * t, at.1 + (y - at.1) * t);
                [x, y, x, y]
            }));
        }
        draw_names(&mut on, &named, &taken, &regular);
    }
    let mag = quake.mag.map_or_else(|| "?".into(), |m| format!("{m:.1}"));
    let after = regular.draw(&mut on, "M", (MARGIN, 190.0), 80.0, 200.0, 0xa1_a1_aa);
    tight.draw(&mut on, &mag, (after + 4.0, 190.0), 180.0, 400.0, 0xff_ff_ff);
    let distance = nearest((quake.lat, quake.lon))
        .map(|t| t.text())
        .unwrap_or_default();
    let mut last = match gauges.first() {
        Some(highest) => format!("Measured up to {:.2} m", highest.height),
        None => depth_text(quake.depth),
    };
    if let Some(first) = last.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    if let Some(number) = wave.and_then(|w| w.number) {
        let text = format!("BMKG warning {number}");
        bold.draw(&mut on, &text, (MARGIN, 398.0), 30.0, 580.0, 0xf5_c6_6b);
    }
    bold.draw(
        &mut on,
        &wave.map_or_else(|| place_name(quake), |w| w.title.to_string()),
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
    let end = regular.draw(&mut on, &last, (MARGIN, 585.0), 30.0, 580.0, 0xb4_b4_bb) + 32.0;
    if ours && !points.is_empty() {
        // written like our own times at sea: BMKG rarely publishes which ones recorded a quake
        let words = "≈ nearby stations";
        regular.draw(&mut on, words, (end, 585.0), NAME_SIZE, 640.0 - end, 0xb4_b4_bb);
    }
    on.encode_png().ok()
}

#[cfg(test)]
mod tests;
