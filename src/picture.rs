//! The picture of a quake for messages and link previews: where it is, the nearest stations, and its figures. For a
//! tsunami also how high the sea may rise, from BMKG's model, and what was measured.
//! 1200 x 630. The coastline and towns are Natural Earth's, the font is Inter (tools/picture-data.py).

use std::f32::consts::TAU;

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    PremultipliedColorU8, Rect, Shader, SpreadMode, Stroke, StrokeDash, Transform,
};
use ttf_parser::{Face, OutlineBuilder};

use crate::model::{Quake, Station, TsunamiGauge};
use crate::time::{DAY, HOUR, Ms};
use crate::towns::{km, nearest};
use crate::watch::{EXPECTED, depth_text, place_name, wib_text};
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
const SEA_CENTER: (f32, f32) = (790.0, 285.0);
const SEA_SCALE: (f64, f64) = (48.0, 74.0);
const SEA_SHIFT: (f64, f64) = (140.0, 90.0);
/// Measured heights with a figure. The others are only dots.
const FIGURES: usize = 5;
/// The sea's colour from each value on, laid over what is below. The first four are BMKG's palest class.
const BANDS: [(f32, u32, f32); 6] = [
    (0.12, 0x17_54_8c, 0.3),
    (0.35, 0x17_54_8c, 0.32),
    (0.6, 0x1f_66_a8, 0.38),
    (0.85, 0x1f_66_a8, 0.55),
    (HALF, 0x48_a4_f5, 0.95),
    (THREE, 0xdf_f0_ff, 1.0),
];
const DEEP: [f32; 3] = [5.0, 5.0, 6.0];

/// What a tsunami adds to the picture.
pub struct Wave<'a> {
    pub title: &'a str,
    /// BMKG's number of the warning, as "PD-2".
    pub number: Option<&'a str>,
    /// None when BMKG's map is not there or cannot be read.
    pub sea: Option<Sea>,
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
        }
    }

    /// Shows most of the sea that rises, and the quake.
    fn of_sea(sea: &Sea, lat: f64, lon: f64) -> Option<Self> {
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
        let fits = (640.0 / (right - left).max(0.1)).min(400.0 / (bottom - top).max(0.1));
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

fn over(below: [f32; 3], rgb: u32, alpha: f32) -> [f32; 3] {
    let [r, g, b] = below;
    let mix = |c: f32, shift: u32| c + (((rgb >> shift) & 0xff) as f32 - c) * alpha;
    [mix(r, 16), mix(g, 8), mix(b, 0)]
}

/// Draws BMKG's coarse pixels as smooth areas with sharp edges.
fn paint_sea(on: &mut Pixmap, map: &Map, sea: &Sea) {
    const W: usize = water::WIDTH;
    // for each column and row of the picture: the first of the four pixels around it, and their weights
    let places = |size: f32, center: f32, start: f64, pixels: usize| -> Vec<Option<(usize, [f32; 4])>> {
        (0..size as usize)
            .map(|at| {
                let degrees = (at as f64 + 0.5 - f64::from(center)) / map.scale;
                let place = (start + degrees) * sea.per_degree - 0.5;
                let first = place.floor();
                let inside = first >= 1.0 && first < pixels as f64 - 2.0;
                inside.then(|| (first as usize - 1, weights((place - first) as f32)))
            })
            .collect()
    };
    let across = places(WIDTH, map.center.0, map.lon - sea.west, W);
    let down = places(HEIGHT, map.center.1, sea.top - map.y, water::HEIGHT);
    let sum = |four: &[f32], by: &[f32; 4]| four.iter().zip(by).map(|(v, w)| v * w).sum::<f32>();
    let mut above = vec![0.0f32; WIDTH as usize];
    for (row, place) in on
        .pixels_mut()
        .as_chunks_mut::<{ WIDTH as usize }>()
        .0
        .iter_mut()
        .zip(down)
    {
        let Some((first, by)) = place else { continue };
        let line = |from: &[f32]| -> Vec<f32> {
            (0..W)
                .map(|x| {
                    by.iter()
                        .enumerate()
                        .map(|(n, w)| w * from.get((first + n) * W + x).unwrap_or(&0.0))
                        .sum()
                })
                .collect()
        };
        let (values, cover) = (line(&sea.values), line(&sea.cover));
        let mut left = 0.0;
        for ((pixel, place), above) in row.iter_mut().zip(&across).zip(&mut above) {
            let Some((first, by)) = place else { continue };
            let four = |of: &[f32]| of.get(*first..first + 4).map_or(0.0, |four| sum(four, by));
            let covered = four(&cover);
            let value = if covered > 0.02 {
                four(&values) / covered
            } else {
                0.0
            };
            // as wide as one pixel, so that the edges are neither jagged nor soft
            let edge = (((value - left).abs() + (value - *above).abs()) * 0.75).max(1e-4);
            (left, *above) = (value, value);
            let fade = ((covered - 0.5) / 0.42).clamp(0.0, 1.0);
            if fade == 0.0 {
                continue;
            }
            let [r, g, b] = BANDS.iter().fold(DEEP, |below, &(from, rgb, alpha)| {
                let t = ((value - from + edge) / (2.0 * edge)).clamp(0.0, 1.0);
                over(below, rgb, alpha * fade * t * t * (3.0 - 2.0 * t))
            });
            if let Some(new) = PremultipliedColorU8::from_rgba(r as u8, g as u8, b as u8, 255) {
                *pixel = new;
            }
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
            let under_words = (x < 430.0 && y < 230.0) || (x < 560.0 && y > 380.0);
            let shows = (40.0..WIDTH - 40.0).contains(&x) && (40.0..500.0).contains(&y) && !under_words;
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

/// The measured heights: a dot each, and figures beside the highest, where there is room.
fn draw_gauges(on: &mut Pixmap, map: &Map, quake: (f32, f32), gauges: &[TsunamiGauge], bold: &Font) {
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
            (x - 6.0, y - 64.0),
        ]
        .into_iter()
        .map(|(left, top)| [left, top, left + wide + 16.0, top + 34.0])
        .find(|[left, top, right, bottom]| {
            *left > 400.0
                && *top > 10.0
                && *right < WIDTH - 10.0
                && *bottom < 520.0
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
}

fn draw_key(on: &mut Pixmap, regular: &Font) {
    const SIZE: f32 = 24.0;
    let name = |step: usize| EXPECTED.get(step).copied().unwrap_or_default();
    let width = |text: &str| regular.line(text, 0.0, 0.0, SIZE).1;
    let mut x = WIDTH - MARGIN + 26.0 - (0..3).map(|step| width(name(step)) + 56.0).sum::<f32>();
    regular.draw(
        on,
        "Highest sea level, BMKG model",
        (x, 548.0),
        SIZE,
        600.0,
        0xb4_b4_bb,
    );
    for (step, bands) in [4, 5, 6].into_iter().enumerate() {
        let [r, g, b] = BANDS
            .iter()
            .take(bands)
            .fold(DEEP, |below, &(_, rgb, alpha)| over(below, rgb, alpha));
        let rgb = (r as u32) << 16 | (g as u32) << 8 | b as u32;
        if let Some(square) = rounded(x, 566.0, 20.0, 20.0, 5.0) {
            on.fill_path(
                &square,
                &paint(rgb, 1.0),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        x = regular.draw(on, name(step), (x + 30.0, 585.0), SIZE, 300.0, 0xe4_e4_e7) + 26.0;
    }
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

pub fn draw(quake: &Quake, before: &[Quake], stations: &[Station], wave: Option<&Wave>) -> Option<Vec<u8>> {
    let sea = wave.and_then(|w| w.sea.as_ref());
    let (map, sea) = sea
        .and_then(|sea| Some((Map::of_sea(sea, quake.lat, quake.lon)?, Some(sea))))
        .unwrap_or_else(|| (Map::around(quake.lat, quake.lon), None));
    let gauges = wave.map_or(&[][..], |w| w.gauges);
    let at = map.near(quake.lat, quake.lon);
    let mut on = Pixmap::new(WIDTH as u32, HEIGHT as u32)?;
    let plain = Transform::identity();
    on.fill(color(0x05_05_06, 1.0));
    if let Some(sea) = sea {
        paint_sea(&mut on, &map, sea);
    }
    if let Some(coast) = coast(&map) {
        on.fill_path(&coast, &paint(0x30_32_38, 1.0), FillRule::EvenOdd, plain, None);
        let line = Stroke {
            width: 1.2,
            ..Stroke::default()
        };
        on.stroke_path(&coast, &paint(0x54_56_5e, 1.0), &line, plain, None);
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
    if sea.is_some() {
        let down = [(0.0, 0.0), (0.45, 0.72), (1.0, 0.9)];
        shade(&mut on, (0.0, 440.0), (0.0, HEIGHT), &down)?;
    }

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

    let (regular, bold, tight) = (
        Font::new(REGULAR, 0.0)?,
        Font::new(BOLD, -0.02)?,
        Font::new(BOLD, -0.045)?,
    );
    if sea.is_some() {
        draw_gauges(&mut on, &map, at, gauges, &bold);
        draw_key(&mut on, &regular);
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
    regular.draw(&mut on, &last, (MARGIN, 585.0), 30.0, 580.0, 0xb4_b4_bb);
    on.encode_png().ok()
}

#[cfg(test)]
mod tests;
