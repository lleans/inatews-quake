use super::*;

type Maps = (&'static [u8], &'static [u8], (f64, f64));

/// BMKG's first and second message about the quake off Flores, 15 August 2026.
pub const FIRST: Maps = (
    include_bytes!("../../tests/samples/20260815050037.ssh.png"),
    include_bytes!("../../tests/samples/20260815050037.tt.png"),
    (-8.33, 121.32),
);
pub const SECOND: Maps = (
    include_bytes!("../../tests/samples/20260815050954.ssh.png"),
    include_bytes!("../../tests/samples/20260815050954.tt.png"),
    (-8.41, 121.39),
);

fn read((height, arrival, at): Maps) -> Option<Sea> {
    Sea::read(height, arrival, &[at])
}

fn highest(sea: &Sea) -> f32 {
    (0..PIXELS).map(|p| sea.value(p)).fold(0.0, f32::max)
}

#[test]
fn the_first_warning_stays_under_half_a_metre_and_the_second_does_not() {
    let (first, second) = (read(FIRST).unwrap(), read(SECOND).unwrap());
    assert!(highest(&first) < HALF, "{}", highest(&first));
    assert!((HALF..THREE).contains(&highest(&second)), "{}", highest(&second));
    assert!((first.per_degree - 12.36).abs() < 0.1, "{}", first.per_degree);
    // 320 pixels around 121.32 east
    assert!((first.west - 108.4).abs() < 0.2, "{}", first.west);
}

#[test]
fn anything_unexpected_gives_no_sea() {
    let (height, arrival, at) = FIRST;
    assert!(Sea::read(b"", arrival, &[at]).is_none());
    assert!(Sea::read(height, &arrival[..5000], &[at]).is_none());
    assert!(Sea::read(arrival, arrival, &[at]).is_none(), "another legend");
    assert!(Sea::read(height, arrival, &[]).is_none());
    assert!(
        Sea::read(height, arrival, &[(-3.1, 118.9)]).is_none(),
        "the grid does not fit there"
    );
    let mut huge = height.to_vec();
    huge[16..24].copy_from_slice(&[0, 0, 255, 255, 0, 0, 255, 255]);
    assert!(Sea::read(&huge, arrival, &[at]).is_none());
}

/// `SEAS=/some/folder cargo test seas` compares with the website's reader. The folder holds `<id>.ssh.png`,
/// `<id>.tt.png` and `<id>.txt`: the epicentre, west, top, scale, then value and cover of each pixel.
#[test]
fn seas_as_the_website_reads_them() {
    let Ok(folder) = std::env::var("SEAS") else { return };
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "txt") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let numbers: Vec<f64> = text.split_whitespace().map(|n| n.parse().unwrap()).collect();
        let png = |kind: &str| std::fs::read(path.with_extension(format!("{kind}.png"))).unwrap();
        let sea = Sea::read(&png("ssh"), &png("tt"), &[(numbers[0], numbers[1])]).unwrap();
        assert!((sea.west - numbers[2]).abs() < 1e-3 && (sea.top - numbers[3]).abs() < 1e-3);
        assert!((sea.per_degree - numbers[4]).abs() < 1e-3);
        let mut off = 0;
        for p in 0..PIXELS {
            let value = f64::from(sea.values[p]) * 80.0 - numbers[5 + 2 * p];
            let cover = f64::from(sea.cover[p]) * 255.0 - numbers[6 + 2 * p];
            off += usize::from(value.abs() > 1.0 || cover.abs() > 1.0);
        }
        println!("{}: {off} pixels differ", path.display());
        assert!(off < 5, "{}: {off} pixels differ", path.display());
    }
}
