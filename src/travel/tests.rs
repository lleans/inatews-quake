use super::*;

const SIZE: usize = 101;
const DEEP: u8 = 44; // sqrt(4000 m) x 0.7
const MIDDLE: (f64, f64) = (0.0, 105.0);

/// 10 by 10 degrees around the equator, cells of 0.1 degrees, everywhere 4000 m deep.
fn open() -> Grid {
    Grid {
        width: SIZE,
        height: SIZE,
        west: 100.0,
        north: 5.0,
        step: 0.1,
        speed: vec![DEEP; SIZE * SIZE],
    }
}

fn metres_a_second() -> f64 {
    f64::from(DEEP) / 0.7 * 9.81f64.sqrt()
}

#[test]
fn it_spreads_as_a_circle_over_an_even_sea() {
    let times = travel_times(&open(), MIDDLE, 0.0);
    for (col, row) in [(90, 50), (50, 10), (90, 80), (10, 20)] {
        let away = f64::from(row - 50).hypot(f64::from(col - 50)) * 0.1 * DEGREE;
        let ratio = times.at(col as isize, row as isize) / (away / metres_a_second());
        assert!((0.98..1.03).contains(&ratio), "{ratio}");
    }
}

#[test]
fn it_goes_around_land_and_starts_over_the_area_that_was_lifted() {
    let mut grid = open();
    for row in 0..90 {
        grid.speed[row * SIZE + 70] = 0; // a wall with its only gap in the south
    }
    let radius = lifted_radius(7.7);
    assert!((47_000.0..49_000.0).contains(&radius), "{radius}");
    let times = travel_times(&grid, MIDDLE, radius);
    assert_eq!(times.at(53, 50), 0.0);
    assert!(times.at(70, 50).is_infinite());
    assert!(times.at(72, 50) > 7.0 * DEGREE / metres_a_second());
}

#[test]
fn names_stand_on_their_lines_and_run_along_them() {
    let grid = open();
    let marks = marks_of(&travel_times(&grid, MIDDLE, 0.0), &grid, MIDDLE);
    assert!(marks.iter().any(|m| m.minutes == 30.0) && marks.iter().any(|m| m.minutes == 60.0));
    for m in marks {
        let away = m.lat.hypot(m.lon - 105.0) * DEGREE / metres_a_second() / 60.0;
        assert!(
            (away / f64::from(m.minutes) - 1.0).abs() < 0.06,
            "{away} {}",
            m.minutes
        );
        let outward = (-m.lat).atan2(m.lon - 105.0).to_degrees();
        assert!((m.turn - outward).to_radians().cos().abs() < 0.1);
        assert!(m.turn.abs() <= 90.0);
    }
}

#[test]
fn the_finest_depths_there_are() {
    let step = |lat, lon| Some((SEAS.iter().find_map(|s| s.around(lat, lon))?.step * 60.0).round());
    assert_eq!([step(5.79, 125.14), step(3.3, 95.9)], [Some(5.0); 2]);
    // Kamchatka, Chile, Japan, Samoa
    for (lat, lon) in [(52.5, 160.3), (-36.0, -73.0), (38.3, 142.4), (-15.5, -172.1)] {
        assert_eq!(step(lat, lon), Some(15.0), "{lat} {lon}");
    }
    assert_eq!(step(36.0, 15.0), None, "the Mediterranean");
    assert!(Arrival::of(36.0, 15.0, 7.0).is_none());
}

/// `TIMES=/some/folder cargo test as_the_website` compares with the website's times. Each `<name>.times` holds the
/// epicentre, the magnitude, and the minutes of every 97th cell, -1 where there are none.
#[test]
fn times_as_the_website_has_them() {
    let Ok(folder) = std::env::var("TIMES") else {
        return;
    };
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "times") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let numbers: Vec<f64> = text.split_whitespace().map(|n| n.parse().unwrap()).collect();
        let arrival = Arrival::of(numbers[0], numbers[1], numbers[2]).unwrap();
        let mut worst = 0.0f64;
        for (i, theirs) in numbers[4..].iter().enumerate() {
            let ours = f64::from(arrival.minutes[i * 97]);
            worst = worst.max((ours - theirs).abs());
        }
        println!("{}: at most {worst:.4} minutes apart", path.display());
        assert_eq!(arrival.marks.len(), numbers[3] as usize);
        assert!(worst < 0.05);
    }
}
