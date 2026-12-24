//! Reads the height of the sea from BMKG's tsunami pictures: where one lies on Earth, and which class each pixel has.
//! The same steps as the website's `lib/tsunami/picture.ts` and `field.ts`, which say more about why.
//!
//! BMKG prints legend, grid, labels and travel times onto its pictures. Two of a message, the height and the travel
//! times, show the same ground, so what differs between them is the height. If anything is not where it belongs, the
//! answer is None: no height is better than a wrong one.

use std::collections::BTreeSet;

use tiny_skia::Pixmap;

use crate::picture::mercator;

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 240;
const PIXELS: usize = WIDTH * HEIGHT;
const W: isize = WIDTH as isize;
const AROUND: [isize; 8] = [-W - 1, -W, -W + 1, -1, 1, W - 1, W, W + 1];

/// From here BMKG's second class begins, 0.5 to 3 m, and its third, over 3 m. Below 1 a value says how solid the
/// palest colour is: BMKG gives no figures for that.
pub const HALF: f32 = 2.0;
pub const THREE: f32 = 2.95;

pub struct Sea {
    /// Value times cover, and cover, for each pixel. The cover falls towards the printed edges.
    pub values: Vec<f32>,
    pub cover: Vec<f32>,
    /// Of the top left corner, in degrees; `top` in Mercator's.
    pub west: f64,
    pub top: f64,
    pub per_degree: f64,
}

impl Sea {
    /// `height` and `arrival` are BMKG's two pictures, `epicentres` the places its star may mark.
    pub fn read(height: &[u8], arrival: &[u8], epicentres: &[(f64, f64)]) -> Option<Self> {
        let (own, base) = (Picture::decode(height)?, Picture::decode(arrival)?);
        if !own.has_legend() {
            return None;
        }
        let (west, top, per_degree) = epicentres.iter().find_map(|&at| locate(&base, at))?;
        let (values, cover) = heights(&own, &base);
        Some(Self {
            values,
            cover,
            west,
            top,
            per_degree,
        })
    }

    pub fn value(&self, p: usize) -> f32 {
        match (self.values.get(p), self.cover.get(p)) {
            (Some(value), Some(cover)) if *cover > 0.0 => value / cover,
            _ => 0.0,
        }
    }
}

struct Picture {
    data: Vec<u8>,
}

impl Picture {
    fn decode(png: &[u8]) -> Option<Self> {
        // the size stands at a fixed place; a huge picture is not even unpacked
        let side = |at: usize| Some(u32::from_be_bytes(png.get(at..at + 4)?.try_into().ok()?) as usize);
        if (side(16)?, side(20)?) != (WIDTH, HEIGHT) {
            return None;
        }
        let data = Pixmap::decode_png(png).ok()?.take();
        Some(Self { data })
    }

    fn rgb(&self, p: usize) -> [f32; 3] {
        match self.data.get(p * 4..p * 4 + 3) {
            Some(&[r, g, b]) => [f32::from(r), f32::from(g), f32::from(b)],
            _ => [0.0; 3],
        }
    }

    /// Whether the legend is where it is cut out. If not, BMKG changed its pictures and none can be read.
    fn has_legend(&self) -> bool {
        const BOX: (usize, usize, usize, usize) = (4, 4, 155, 41);
        let (left, top, right, bottom) = BOX;
        let sides = (left..=right).flat_map(|x| [(x, top), (x, bottom)]);
        let ends = (top..=bottom).flat_map(|y| [(left, y), (right, y)]);
        let line: Vec<bool> = sides
            .chain(ends)
            .map(|(x, y)| self.rgb(y * WIDTH + x).iter().all(|v| (v - 160.0).abs() < 16.0))
            .collect();
        let grey = line.iter().filter(|is| **is).count() as f32 / line.len() as f32;
        let sample = |x: usize, green: f32| {
            let [r, g, b] = self.rgb(31 * WIDTH + x);
            r > 235.0 && (g - green).abs() < 24.0 && b < 90.0
        };
        grey > 0.9 && sample(14, 55.0) && sample(62, 188.0) && sample(116, 255.0)
    }

    /// The red star on the epicentre, or None when it is not there in one piece.
    fn star(&self) -> Option<(f64, f64)> {
        let (mut n, mut sum) = (0usize, (0usize, 0usize));
        let (mut west, mut east, mut north, mut south) = (WIDTH, 0, HEIGHT, 0);
        for p in 0..PIXELS {
            let [r, g, b] = self.rgb(p);
            if r < 200.0 || g > 70.0 || b > 70.0 {
                continue;
            }
            let (x, y) = (p % WIDTH, p / WIDTH);
            n += 1;
            sum = (sum.0 + x, sum.1 + y);
            (west, east) = (west.min(x), east.max(x));
            (north, south) = (north.min(y), south.max(y));
        }
        let whole = (30..=50).contains(&n) && east - west < 14 && south - north < 14;
        whole.then(|| (sum.0 as f64 / n as f64 + 0.5, sum.1 as f64 / n as f64 + 0.5))
    }

    /// The star's pixels, with the pink where it meets its white outline.
    fn star_pixels(&self) -> BTreeSet<usize> {
        let Some((x, y)) = self.star() else {
            return BTreeSet::new();
        };
        let range = |middle: f64, size: usize| {
            let first = middle as usize;
            first.saturating_sub(12).max(1)..(first + 13).min(size - 1)
        };
        range(y, HEIGHT)
            .flat_map(|y| range(x, WIDTH).map(move |x| y * WIDTH + x))
            .filter(|&p| {
                let [r, g, _] = self.rgb(p);
                r > 200.0 && r - g > 20.0
            })
            .collect()
    }

    /// For each column and row, how many lone white dots it holds: BMKG's grid is dotted.
    fn dots(&self) -> (Vec<f64>, Vec<f64>) {
        let white = |p: usize| self.rgb(p).iter().all(|v| *v > 200.0);
        let (mut columns, mut rows) = (vec![0.0; WIDTH], vec![0.0; HEIGHT]);
        for y in 1..HEIGHT - 1 {
            for x in 1..WIDTH - 1 {
                let p = y * WIDTH + x;
                if !white(p) {
                    continue;
                }
                if !white(p - WIDTH)
                    && !white(p + WIDTH)
                    && let Some(count) = columns.get_mut(x)
                {
                    *count += 1.0;
                }
                if !white(p - 1)
                    && !white(p + 1)
                    && let Some(count) = rows.get_mut(y)
                {
                    *count += 1.0;
                }
            }
        }
        (columns, rows)
    }
}

/// How well grid lines at these places fit the counted dots: their mean, 0 when too few lie in the picture.
fn strength(counts: &[f64], step: f64, at: impl Fn(f64) -> f64, from: f64, to: f64) -> f64 {
    let mut sorted = counts.to_vec();
    sorted.sort_by(f64::total_cmp);
    let quiet = sorted.get(sorted.len() / 2).copied().unwrap_or_default();
    let (mut sum, mut n) = (0.0, 0);
    let mut line = (from / step).ceil() * step;
    while line <= to {
        let p = at(line).floor();
        line += step;
        if p < 3.0 || p > counts.len() as f64 - 4.0 {
            continue;
        }
        let near = counts.get(p as usize - 1..=p as usize + 1).unwrap_or_default();
        sum += near.iter().copied().fold(0.0, f64::max) - quiet;
        n += 1;
    }
    if n >= 2 { sum / f64::from(n) } else { 0.0 }
}

/// Where the picture lies: the star gives the place, the grid the scale. The grid must then fall on whole degrees
/// both ways; when it does not, or two scales fit alike, the answer is None.
fn locate(picture: &Picture, (lat, lon): (f64, f64)) -> Option<(f64, f64, f64)> {
    let latitude = |degrees: f64| degrees.to_radians().exp().atan().to_degrees() * 2.0 - 90.0;
    let (x, y) = picture.star()?;
    let (columns, rows) = picture.dots();
    // the Pacific's pictures run on over the date line
    let lon = if lon < -62.0 { lon + 360.0 } else { lon };
    let middle = mercator(lat);
    let (wide, high) = (WIDTH as f64, HEIGHT as f64);
    let fit = |step: f64, per: f64| {
        let across = strength(
            &columns,
            step,
            |l| x + (l - lon) * per,
            lon - x / per,
            lon + (wide - x) / per,
        );
        let down = strength(
            &rows,
            step,
            |l| y + (middle - mercator(l)) * per,
            latitude(middle - (high - y) / per),
            latitude(middle + y / per),
        );
        (across / high).min(down / wide)
    };
    let tried: Vec<(f64, f64)> = [1.0, 2.0, 5.0, 10.0, 25.0, 50.0]
        .into_iter()
        .flat_map(|step| (200..=520).map(move |quarter| (step, f64::from(quarter) / 4.0 / step)))
        .map(|(step, per)| (per, fit(step, per)))
        .collect();
    let best = tried.iter().map(|t| t.1).fold(0.0, f64::max);
    if best < 0.1 {
        return None;
    }
    let top = tried.iter().find(|t| t.1 == best)?.0;
    let like = |per: f64| (per / top - 1.0).abs() < 0.02;
    if tried.iter().any(|t| t.1 > best * 0.8 && !like(t.0)) {
        return None;
    }
    let equal: Vec<f64> = tried
        .iter()
        .filter(|t| t.1 > best * 0.98 && like(t.0))
        .map(|t| t.0)
        .collect();
    let per = equal.iter().sum::<f64>() / equal.len() as f64;
    Some((lon - x / per, middle + y / per, per))
}

// ---- the height ----

/// A value for every pixel, 0 outside of the picture.
struct Grid(Vec<f32>);

impl Grid {
    fn new() -> Self {
        Self(vec![0.0; PIXELS])
    }
    fn at(&self, p: isize) -> f32 {
        usize::try_from(p)
            .ok()
            .and_then(|p| self.0.get(p))
            .copied()
            .unwrap_or_default()
    }
    fn is(&self, p: isize) -> bool {
        self.at(p) > 0.0
    }
    fn set(&mut self, p: isize, value: f32) {
        if let Some(place) = usize::try_from(p).ok().and_then(|p| self.0.get_mut(p)) {
            *place = value;
        }
    }
}

struct Layer {
    values: Grid,
    /// 1 where the height could be read.
    known: Grid,
    /// How much of a pixel may be drawn: 0 under legend and labels, then rising, so that the sea ends softly there.
    open: Grid,
    star: BTreeSet<usize>,
}

fn all() -> std::ops::Range<isize> {
    0..PIXELS as isize
}

/// BMKG colours the height on a sliding scale from yellow over orange to red.
fn value_of(green: f32) -> f32 {
    if green <= 8.0 {
        3.0
    } else if green <= 170.0 {
        2.0 + 0.94 * (170.0 - green) / 170.0
    } else {
        1.0 + (255.0 - green.min(255.0)) / 85.0
    }
}

fn open() -> Grid {
    let mut open = Grid::new();
    for p in all() {
        let (x, y) = (p % W, p / W);
        let edge = [
            x - 28,
            y - 16,
            W - 4 - x,
            HEIGHT as isize - 15 - y,
            (x - 159).max(y - 45) - 1,
        ]
        .into_iter()
        .min()
        .unwrap_or(-1);
        if edge >= 0 {
            open.set(p, (0.52 + edge as f32 * 0.04).min(1.0));
        }
    }
    open
}

fn heights(own: &Picture, base: &Picture) -> (Vec<f32>, Vec<f32>) {
    let mut layer = Layer {
        values: Grid::new(),
        known: Grid::new(),
        open: open(),
        star: base.star_pixels(),
    };
    let mut grey = Grid::new();
    for p in 0..PIXELS {
        let at = p as isize;
        if !layer.open.is(at) || layer.star.contains(&p) {
            continue;
        }
        let ([r0, g0, b0], [r, g, blue]) = (base.rgb(p), own.rgb(p));
        if b0 - r0 < 22.0 {
            grey.set(at, 1.0); // the sea is teal; land, letters, grid and lines are grey
        }
        if blue < 200.0 && r > 248.0 {
            // solid colour, whatever lies below; it holds no blue, so blue is the share of white on top
            layer.values.set(at, value_of((g - blue) / (1.0 - blue / 255.0)));
            layer.known.set(at, 1.0);
            continue;
        }
        // The colour lies over the sea and the white lines over both. Red then tells how solid the colour is, line
        // or not; blue tells the same only where no line is, and there green tells the colour.
        let solid = (r - r0) / (255.0 - r0);
        let bare = (1.0 - blue / b0 - solid).abs() < 0.07;
        if grey.is(at) && (r0 > 190.0 || solid < 0.03) {
            continue;
        }
        // red rising while blue does not fall is a letter that moved
        if !bare && (solid > 0.9 || solid < 0.0 || blue > b0 - 3.0) {
            continue;
        }
        layer.known.set(at, 1.0);
        if solid > 0.03 {
            let coloured = value_of((g - (1.0 - solid) * g0) / solid) - (1.0 - solid);
            layer.values.set(
                at,
                if solid < 0.5 || !bare {
                    solid
                } else {
                    solid.max(coloured)
                },
            );
        }
    }
    layer.close_thin();
    layer.close_star();
    layer.close_thin(); // the star's outline
    layer.mend_shore(&grey);
    layer.drop_specks(true, HALF, 4, HALF - 0.05);
    layer.drop_specks(true, 0.1, 12, 0.0);
    for solid in [0.85, 0.6, 0.35, 0.12] {
        layer.drop_specks(false, solid, 16, solid + 0.05);
    }
    let read = layer.values.0.clone();
    layer.blur();
    let cover: Vec<f32> = layer
        .known
        .0
        .iter()
        .zip(&layer.open.0)
        .map(|(known, open)| known * open)
        .collect();
    let values = read
        .iter()
        .zip(&layer.values.0)
        // never smooths BMKG's worst class away
        .map(|(&read, &smooth)| if read >= THREE { read } else { smooth })
        .zip(&cover)
        .map(|(value, cover)| value * cover)
        .collect();
    (values, cover)
}

impl Layer {
    /// Fills what a thin mark covers, a line, a grid dot or the stroke of a letter: a few pixels, and only between
    /// real readings on both sides. An island or a wide label is wider.
    fn close_thin(&mut self) {
        let before = Grid(self.known.0.clone());
        for p in all() {
            if before.is(p) || !self.open.is(p) {
                continue;
            }
            let most = if self.star.contains(&(p as usize)) { 4 } else { 3 };
            let reach = |step: isize| {
                let mut n = 1;
                while n <= most && !before.is(p + n * step) && self.open.is(p + n * step) {
                    n += 1;
                }
                n
            };
            let (mut sum, mut n) = (0.0, 0.0);
            for step in [1, W, W + 1, W - 1] {
                let (a, b) = (reach(-step), reach(step));
                let (one, other) = (p - a * step, p + b * step);
                if a + b - 1 > most || !before.is(one) || !before.is(other) {
                    continue;
                }
                let (near, far) = (a as f32, b as f32);
                sum += (self.values.at(one) * far + self.values.at(other) * near) / (near + far);
                n += 1.0;
            }
            if n > 0.0 {
                self.values.set(p, sum / n);
                self.known.set(p, 1.0);
            }
        }
    }

    /// What is left of the star, its middle, takes the highest value that a real part of its edge reaches.
    fn close_star(&mut self) {
        let is_star = |p: isize| usize::try_from(p).is_ok_and(|p| self.star.contains(&p));
        let read = |p: &isize| self.known.is(*p) && !is_star(*p);
        let edge: BTreeSet<isize> = self
            .star
            .iter()
            .map(|&p| p as isize)
            // the white outline is as unreadable as the star itself
            .flat_map(|p| AROUND.map(|step| p + step).into_iter().chain([p]))
            .filter(|p| !read(p))
            .flat_map(|p| AROUND.map(|step| p + step))
            .filter(read)
            .collect();
        let mut edge: Vec<f32> = edge.into_iter().map(|p| self.values.at(p)).collect();
        edge.sort_by(|a, b| b.total_cmp(a));
        let enough = 3.max(edge.len().div_ceil(10));
        let Some(&highest) = edge.get(enough - 1) else {
            return;
        };
        for p in self.star.iter().map(|&p| p as isize) {
            if !self.known.is(p) {
                self.values.set(p, highest);
                self.known.set(p, 1.0);
            }
        }
    }

    /// Runs the sea on under the coast by a few pixels: the picture's own land covers that.
    fn run_under(&mut self) {
        for _ in 0..5 {
            let before = Grid(self.known.0.clone());
            for p in all() {
                if before.is(p) || !self.open.is(p) {
                    continue;
                }
                let near: Vec<f32> = AROUND
                    .iter()
                    .filter(|step| before.is(p + **step))
                    .map(|step| self.values.at(p + step))
                    .collect();
                if near.len() >= 2 {
                    self.values.set(p, near.iter().sum::<f32>() / near.len() as f32);
                    self.known.set(p, 1.0);
                }
            }
        }
    }

    /// The model's coarse cells thin out within 2 pixels of a coast. There the sea further out counts, unless lower.
    fn mend_shore(&mut self, grey: &Grid) {
        let before = Grid(self.values.0.clone());
        let land = |p: isize| grey.is(p) && !self.known.is(p);
        let shore: Vec<isize> = (2 * W..PIXELS as isize - 2 * W)
            .filter(|&p| {
                self.known.is(p)
                    && [1, 2, W, 2 * W]
                        .iter()
                        .any(|step| land(p - step) || land(p + step))
            })
            .collect();
        for &p in &shore {
            self.known.set(p, 0.0);
        }
        self.run_under();
        for &p in &shore {
            let was = before.at(p);
            let now = if self.known.is(p) {
                self.values.at(p).max(was)
            } else {
                was
            };
            self.values.set(p, now);
            self.known.set(p, 1.0);
        }
    }

    /// Sets every patch of fewer than `least` pixels above the limit, or below it, to `to`.
    fn drop_specks(&mut self, above: bool, limit: f32, least: usize, to: f32) {
        let mut seen = Grid::new();
        for first in all() {
            let inside = |p: isize| self.known.is(p) && (self.values.at(p) >= limit) == above;
            if seen.is(first) || !inside(first) {
                continue;
            }
            seen.set(first, 1.0);
            let mut patch = vec![first];
            let mut next = 0;
            while let Some(&p) = patch.get(next) {
                next += 1;
                for q in [p - 1, p + 1, p - W, p + W] {
                    if !seen.is(q) && inside(q) {
                        seen.set(q, 1.0);
                        patch.push(q);
                    }
                }
            }
            if patch.len() < least {
                for p in patch {
                    self.values.set(p, to);
                }
            }
        }
    }

    /// One pass of a small blur that leaves unknown pixels out of every mean.
    fn blur(&mut self) {
        for step in [1, W] {
            let before = Grid(self.values.0.clone());
            for p in all().filter(|&p| self.known.is(p)) {
                let (mut sum, mut weight) = (2.0 * before.at(p), 2.0);
                for q in [p - step, p + step] {
                    if self.known.is(q) {
                        sum += before.at(q);
                        weight += 1.0;
                    }
                }
                self.values.set(p, sum / weight);
            }
        }
    }
}

#[cfg(test)]
pub mod tests;
