//! Prints how far the lens shifts red and blue in RAW photos, as the app measures it.
//! Photos are numbered in the order given. `--tiles` adds what single tiles say, as
//! distance, quarter, shift and uncertainty of red, and the same of blue.

use culler_image::Curve;
use culler_image::raw::RawFile;
use std::time::Instant;

fn main() {
    let (flags, photos): (Vec<_>, Vec<_>) = std::env::args()
        .skip(1)
        .partition(|one| one.starts_with("--"));
    let with_tiles = flags.iter().any(|flag| flag == "--tiles");
    for (number, photo) in (1..).zip(photos) {
        let mut raw = RawFile::open(photo.as_ref()).expect("a RAW photo");
        let (camera, aperture) = (raw.info().make.clone(), raw.info().aperture);
        raw.keep().expect("sensor data");
        let start = Instant::now();
        let shift = raw.color_shift(4).expect("a mosaic");
        let took = start.elapsed();
        let tiles = raw.color_tiles(4).unwrap();
        println!(
            "{number} {camera} f/{aperture:.1}, {} tiles, {:.0} ms",
            tiles.len(),
            took.as_secs_f64() * 1e3
        );
        for (color, name, curve) in [(0, "red ", shift.red), (1, "blue", shift.blue)] {
            let found = tiles.iter().filter_map(|tile| {
                let (shift, _) = tile.shifts[color]?;
                Some((tile.distance, shift))
            });
            let found: Vec<(f32, f32)> = found.collect();
            let rings = (0..10).map(|ring| {
                let inside = |r: f32| (r * 10.0) as i32 == ring;
                let of = found.iter().filter(|(r, _)| inside(*r));
                middle(of.map(|(_, shift)| *shift).collect())
            });
            let rings: Vec<String> = rings.collect();
            let left = |curve: &Curve| {
                let outer = found.iter().filter(|(r, _)| *r > 0.3);
                middle(
                    outer
                        .map(|(r, shift)| (shift - curve.at(*r)).abs())
                        .collect(),
                )
            };
            println!(
                "  {name} {:4} tiles, rings {} | beyond 0.3: {} -> {}, end {:.2}, {:?}",
                found.len(),
                rings.join(" "),
                left(&Curve::default()),
                left(&curve),
                curve.end,
                curve.factors
            );
        }
        if with_tiles {
            for tile in &tiles {
                let shift = |color: usize| match tile.shifts[color] {
                    Some((shift, squared)) => format!("{shift:.3} {:.3}", squared.sqrt()),
                    None => "- -".into(),
                };
                let (red, blue) = (shift(0), shift(1));
                println!("tile {:.3} {} {red} {blue}", tile.distance, tile.quarter);
            }
        }
    }
}

fn middle(mut values: Vec<f32>) -> String {
    if values.len() < 5 {
        return "  .  ".into();
    }
    values.sort_by(f32::total_cmp);
    format!("{:+.2}", values[values.len() / 2])
}
