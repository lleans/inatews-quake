//! Where a place is, in words: "147 km southwest of Bandar Lampung". And whether a place can be right for its name.

use crate::parse::words;

const TOWNS: &str = include_str!("picture/towns.tsv");
const DIRECTIONS: [&str; 8] = [
    "north",
    "northeast",
    "east",
    "southeast",
    "south",
    "southwest",
    "west",
    "northwest",
];

#[derive(Debug, PartialEq)]
pub struct Town {
    pub name: &'static str,
    pub km: f64,
    /// Of the place, seen from the town.
    pub direction: &'static str,
}

/// Distance in km between two (lat, lon).
pub fn km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la, lb) = (a.0.to_radians(), b.0.to_radians());
    let h = ((lb - la) / 2.0).sin().powi(2)
        + la.cos() * lb.cos() * ((b.1 - a.1).to_radians() / 2.0).sin().powi(2);
    12_742.0 * h.sqrt().min(1.0).asin()
}

fn direction(from: (f64, f64), to: (f64, f64)) -> &'static str {
    let (la, lb, d) = (
        from.0.to_radians(),
        to.0.to_radians(),
        (to.1 - from.1).to_radians(),
    );
    let angle = (d.sin() * lb.cos()).atan2(la.cos() * lb.sin() - la.sin() * lb.cos() * d.cos());
    let eighth = (angle.to_degrees().rem_euclid(360.0) / 45.0).round() as usize % 8;
    DIRECTIONS.get(eighth).copied().unwrap_or("north")
}

fn towns() -> impl Iterator<Item = (&'static str, (f64, f64))> {
    TOWNS.lines().filter_map(|line| {
        let mut parts = line.split('\t');
        let name = parts.next()?;
        Some((name, (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?)))
    })
}

pub fn nearest(place: (f64, f64)) -> Option<Town> {
    towns()
        .map(|(name, at)| (name, at, km(place, at)))
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(name, at, km)| Town {
            name,
            km,
            direction: direction(at, place),
        })
}

impl Town {
    pub fn text(&self) -> String {
        match self.km.round() {
            km if km < 5.0 => format!("At {}", self.name),
            km => format!("{km} km {} of {}", self.direction, self.name),
        }
    }
}

/// A station farther than this from every town in its name is in the wrong place. On 26 December 2026 the wrong ones
/// were 104 km away and more, and all others 58 km at most.
const FAR_KM: f64 = 80.0;

/// The towns in and around Indonesia, to look for in the names of stations.
pub struct Nearby(Vec<(String, (f64, f64))>);

/// Its words with a space around each, so that one name is found in another as a whole.
fn spaced(name: &str) -> String {
    format!(" {} ", words(name).join(" "))
}

impl Nearby {
    pub fn new() -> Self {
        let near = |(lat, lon)| (-12.0..=7.0).contains(&lat) && (94.0..=142.0).contains(&lon);
        // a name of three letters is too often another word
        let towns = towns().filter(|&(name, at)| near(at) && name.len() > 3);
        Self(towns.map(|(name, at)| (spaced(name), at)).collect())
    }

    /// Whether `name` has a town in it, and none of those in it is near `place`.
    pub fn far(&self, name: &str, place: (f64, f64)) -> bool {
        let name = spaced(name);
        let named = self.0.iter().filter(|(town, _)| name.contains(town));
        let nearest = named.map(|(_, at)| km(place, *at)).min_by(f64::total_cmp);
        nearest.is_some_and(|km| km > FAR_KM)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_in_words() {
        let words = |lat, lon| nearest((lat, lon)).unwrap().text();
        assert_eq!(words(-6.261, 104.235), "147 km southwest of Bandar Lampung");
        assert_eq!(words(-0.9, 119.83), "At Palu");
        assert_eq!(
            direction((0.0, 179.0), (0.0, -179.0)),
            "east",
            "across the date line"
        );
        assert!((km((0.0, 179.5), (0.0, -179.5)) - 111.19).abs() < 0.01);
        assert_eq!(km((1.0, 2.0), (1.0, 2.0)), 0.0);
        assert_eq!(towns().count(), TOWNS.lines().count());
    }

    #[test]
    fn a_place_that_cannot_be_right_for_its_name() {
        let towns = Nearby::new();
        let far = |name, lat, lon| towns.far(name, (lat, lon));
        // where BMKG has it, 104 km from the town, and where it should be
        assert!(far("Kantor BPBD Kota Probolinggo", -7.55, 112.23));
        assert!(!far("Kantor BPBD Kota Probolinggo", -7.75, 113.21));
        // one near town is enough
        assert!(!far("Palu, Manado", -0.9, 119.8));
        // no town in it: nothing to compare with
        assert!(!far("Cimerak Jawa Barat", 50.0, 10.0) && !far("", -7.55, 112.23));
        // only whole words count
        assert!(!far("Paluta", 50.0, 10.0) && far("PALU (Mutiara)", 50.0, 10.0));
    }
}
