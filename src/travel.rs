//! When the first wave of a tsunami is where, by our own calculation. It runs at sqrt(g x depth), so it spreads like
//! light through glass of changing thickness: solved once with the fast marching method (Sethian, 1996).
//! The same steps as the website's `lib/tsunami/travel.ts`, which says more about why.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::f64::consts::TAU;

use tiny_skia::Pixmap;

/// NOAA's ETOPO1 as a grey picture of speeds: sqrt(depth in metres) x 0.7, for at least 10 m; 0 is land.
/// `west` and `north`: the middle of the first cell; `step`: degrees from one to the next.
struct Depths {
    png: &'static [u8],
    west: f64,
    north: f64,
    step: f64,
}

/// The finest first: around Indonesia every 5 arc-minutes, and from Africa to the Americas every 15.
static SEAS: [Depths; 2] = [
    Depths {
        png: include_bytes!("travel/near.png"),
        west: 90.0,
        north: 18.0,
        step: 1.0 / 12.0,
    },
    Depths {
        png: include_bytes!("travel/far.png"),
        west: 20.0 + 1.0 / 12.0,
        north: 66.0 - 1.0 / 12.0,
        step: 0.25,
    },
];

const DEGREE: f64 = 111_195.0;

/// The lines on the map stand this many minutes apart, like BMKG's, and end after so many.
pub const LINE_EVERY: f32 = 30.0;
pub const LAST_LINE: f32 = 720.0;
/// Degrees from the edge of the grid over which the lines fade, as nothing is known beyond.
const FADE: f64 = 2.5;
/// Directions from the epicentre in which a line may get its name.
const RAYS: u8 = 32;
/// Cells of open sea a name needs on every side.
const ROOM: isize = 3;

/// A place on a line, for its name. `turn` is how the line runs there, in degrees clockwise.
pub struct Mark {
    pub lat: f64,
    pub lon: f64,
    pub minutes: f32,
    pub turn: f64,
}

pub struct Arrival {
    pub width: usize,
    pub height: usize,
    /// The middle of the first cell, and degrees from one to the next.
    pub west: f64,
    pub north: f64,
    pub step: f64,
    /// Minutes after the quake times cover, and cover, for each cell.
    pub minutes: Vec<f32>,
    pub cover: Vec<f32>,
    pub marks: Vec<Mark>,
}

struct Grid {
    width: usize,
    height: usize,
    west: f64,
    north: f64,
    step: f64,
    speed: Vec<u8>,
}

/// Seconds from the epicentre to each cell, infinite on land and where the sea does not lead.
struct Times {
    width: usize,
    height: usize,
    seconds: Vec<f32>,
}

impl Times {
    fn at(&self, col: isize, row: isize) -> f64 {
        let inside = (0..self.width as isize).contains(&col) && (0..self.height as isize).contains(&row);
        let cell = inside.then_some(row * self.width as isize + col);
        cell.and_then(|cell| self.seconds.get(cell as usize))
            .map_or(f64::INFINITY, |&time| f64::from(time))
    }
}

/// How far from the epicentre the sea is lifted at once, in metres: a disc as large as the area that breaks
/// (Strasser and others, 2010).
fn lifted_radius(mag: f64) -> f64 {
    1000.0 * (10f64.powf(-3.476 + 0.952 * mag) / (TAU / 2.0)).sqrt()
}

impl Arrival {
    /// None where no depths are known.
    pub fn of(lat: f64, lon: f64, mag: f64) -> Option<Self> {
        let grid = SEAS.iter().find_map(|sea| sea.around(lat, lon))?;
        let lon = grid.west + (lon - grid.west).rem_euclid(360.0);
        let times = travel_times(&grid, (lat, lon), lifted_radius(mag));
        let marks = marks_of(&times, &grid, (lat, lon));
        let (minutes, cover) = spread(&times, grid.step);
        Some(Self {
            width: grid.width,
            height: grid.height,
            west: grid.west,
            north: grid.north,
            step: grid.step,
            minutes,
            cover,
            marks,
        })
    }
}

impl Depths {
    /// The grid, if the place lies well inside.
    fn around(&self, lat: f64, lon: f64) -> Option<Grid> {
        // the size stands at a fixed place in a PNG; most grids need not be unpacked
        let side = |at: usize| Some(u32::from_be_bytes(self.png.get(at..at + 4)?.try_into().ok()?) as usize);
        let (width, height) = (side(16)?, side(20)?);
        let (across, down) = ((lon - self.west).rem_euclid(360.0), self.north - lat);
        let inside = |v: f64, cells: usize| v > 1.0 && v < (cells - 1) as f64 * self.step - 1.0;
        if !inside(across, width) || !inside(down, height) {
            return None;
        }
        let picture = Pixmap::decode_png(self.png).ok()?;
        Some(Grid {
            width,
            height,
            west: self.west,
            north: self.north,
            step: self.step,
            speed: picture.data().iter().step_by(4).copied().collect(),
        })
    }
}

fn travel_times(grid: &Grid, (lat, lon): (f64, f64), radius: f64) -> Times {
    let (width, height) = (grid.width as isize, grid.height as isize);
    let dy = grid.step * DEGREE;
    // a cell's width in metres, by row
    let across = |row: isize| dy * (grid.north - row as f64 * grid.step).to_radians().cos();
    let metres_a_second = 9.81f64.sqrt() / 0.7;
    let speed = |col: isize, row: isize| {
        let value = grid.speed.get((row * width + col) as usize);
        f64::from(value.copied().unwrap_or(0)) * metres_a_second
    };
    let mut times = Times {
        width: grid.width,
        height: grid.height,
        seconds: vec![f32::INFINITY; grid.width * grid.height],
    };
    let mut done = vec![false; times.seconds.len()];
    // The earliest first. Bits of floats from 0 up are in the order of the floats.
    let mut heap: BinaryHeap<Reverse<(u32, isize)>> = BinaryHeap::new();
    let set = |times: &mut Times, heap: &mut BinaryHeap<_>, cell: isize, time: f64| {
        if let Some(known) = times.seconds.get_mut(cell as usize)
            && (time as f32) < *known
        {
            *known = time as f32;
            heap.push(Reverse(((time as f32).to_bits(), cell)));
        }
    };

    // the sea within `radius` starts at once, and the cells just outside it straight from its edge;
    // where that is all land, the nearest sea starts
    let (x, y) = ((lon - grid.west) / grid.step, (grid.north - lat) / grid.step);
    for wider in 0..11u8 {
        let reach = radius / dy + 1.5 + f64::from(wider);
        let range = |middle: f64, size: isize| {
            ((middle - reach).ceil() as isize).max(0)..=((middle + reach).floor() as isize).min(size - 1)
        };
        for row in range(y, height) {
            for col in range(x, width) {
                let away = ((col as f64 - x) * across(row)).hypot((row as f64 - y) * dy);
                let v = speed(col, row);
                if v > 0.0 && away < reach * dy {
                    set(
                        &mut times,
                        &mut heap,
                        row * width + col,
                        (away - radius).max(0.0) / v,
                    );
                }
            }
        }
        if !heap.is_empty() {
            break;
        }
    }

    while let Some(Reverse((_, cell))) = heap.pop() {
        match done.get_mut(cell as usize) {
            Some(done) if !*done => *done = true,
            _ => continue,
        }
        let (col, row) = (cell % width, cell / width);
        for (c, r) in [(col - 1, row), (col + 1, row), (col, row - 1), (col, row + 1)] {
            if !(0..width).contains(&c) || !(0..height).contains(&r) {
                continue;
            }
            let is_done = |c: isize, r: isize| {
                (0..width).contains(&c) && done.get((r * width + c) as usize).copied().unwrap_or(false)
            };
            let v = speed(c, r);
            if v == 0.0 || is_done(c, r) {
                continue;
            }
            let from = |c: isize, r: isize| {
                if is_done(c, r) {
                    times.at(c, r)
                } else {
                    f64::INFINITY
                }
            };
            let (a, b) = (
                from(c - 1, r).min(from(c + 1, r)),
                from(c, r - 1).min(from(c, r + 1)),
            );
            let (slow, dx) = (1.0 / v, across(r));
            // a front crossing the cell at a slant, else one that comes straight along a row or a column
            let mut time = (a + dx * slow).min(b + dy * slow);
            if a.is_finite() && b.is_finite() {
                let (p, q) = (dx.powi(-2), dy.powi(-2));
                let mean = (a * p + b * q) / (p + q);
                let root = mean * mean - (a * a * p + b * b * q - slow * slow) / (p + q);
                let slant = mean + root.max(0.0).sqrt();
                if root >= 0.0 && slant >= a.max(b) {
                    time = time.min(slant);
                }
            }
            set(&mut times, &mut heap, r * width + c, time);
        }
    }
    times
}

/// Minutes times cover, and cover. The sea goes one cell on under the coast, as the map cuts it at its own.
fn spread(times: &Times, step: f64) -> (Vec<f32>, Vec<f32>) {
    let (width, height) = (times.width as isize, times.height as isize);
    (0..width * height)
        .map(|cell| {
            let (col, row) = (cell % width, cell / width);
            let mut time = times.at(col, row);
            if time.is_infinite() {
                let near: Vec<f64> = (row - 1..=row + 1)
                    .flat_map(|r| (col - 1..=col + 1).map(move |c| times.at(c, r)))
                    .filter(|time| time.is_finite())
                    .collect();
                if near.is_empty() {
                    return (0.0, 0.0);
                }
                time = near.iter().sum::<f64>() / near.len() as f64;
            }
            let edge = col.min(row).min(width - 1 - col).min(height - 1 - row);
            let cover = (edge as f64 * step / FADE).min(1.0);
            ((time / 60.0 * cover) as f32, cover as f32)
        })
        .unzip()
}

/// Where straight ways out from the epicentre cross the lines of the whole hours, and that of the first half hour.
fn marks_of(times: &Times, grid: &Grid, from: (f64, f64)) -> Vec<Mark> {
    let every = f64::from(LINE_EVERY);
    let mut marks = Vec::new();
    for ray in 0..RAYS {
        let (sin, cos) = (f64::from(ray) / f64::from(RAYS) * TAU).sin_cos();
        let ((mut lat, mut lon), mut before) = (from, f64::INFINITY);
        loop {
            lat += cos * grid.step;
            lon += sin * grid.step / lat.to_radians().cos();
            let col = ((lon - grid.west) / grid.step).round() as isize;
            let row = ((grid.north - lat) / grid.step).round() as isize;
            if !(0..grid.width as isize).contains(&col) || !(0..grid.height as isize).contains(&row) {
                break;
            }
            let now = times.at(col, row) / 60.0;
            let line = (now / every).floor();
            // one line further than a cell ago, and not from one side of an island to the other
            let crossed = before.is_finite()
                && now - before < every / 2.0
                && (line - (before / every).floor() - 1.0).abs() < 0.5;
            before = now;
            let minutes = (line * every) as f32;
            let named = line < 1.5 || line % 2.0 < 0.5;
            let open = || {
                (row - ROOM..=row + ROOM)
                    .all(|r| (col - ROOM..=col + ROOM).all(|c| times.at(c, r).is_finite()))
            };
            if !crossed || !named || minutes > LAST_LINE || !open() {
                continue;
            }
            let across = (times.at(col + 1, row) - times.at(col - 1, row)) / lat.to_radians().cos();
            let down = times.at(col, row + 1) - times.at(col, row - 1);
            let turn = across.atan2(-down).to_degrees();
            marks.push(Mark {
                lat,
                lon,
                minutes,
                // never upside down
                turn: if turn > 90.0 {
                    turn - 180.0
                } else if turn <= -90.0 {
                    turn + 180.0
                } else {
                    turn
                },
            });
        }
    }
    marks
}

#[cfg(test)]
mod tests;
