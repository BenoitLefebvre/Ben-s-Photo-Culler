//! Compares developed RAW photos with their exports from Lightroom.

#[path = "support/compare.rs"]
mod compare;
#[path = "support/detail.rs"]
mod detail;
#[path = "support/shots.rs"]
mod shots;

use compare::{Score, ciede2000, compare};
use culler_develop::corner_light;
use culler_image::{DecoderPool, PixelBuf, Want};

fn pool() -> DecoderPool {
    DecoderPool::new(env!("CARGO_BIN_EXE_culler-decoder-develop").into(), 1)
}

/// The test data published by Sharma, Wu and Dalal.
#[test]
fn color_differences_match_the_published_pairs() {
    #[rustfmt::skip]
    let pairs = [
        ([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485], 2.0425),
        ([50.0, 3.1571, -77.2803], [50.0, 0.0, -82.7485], 2.8615),
        ([50.0, 2.8361, -74.0200], [50.0, 0.0, -82.7485], 3.4412),
        ([50.0, -1.3802, -84.2814], [50.0, 0.0, -82.7485], 1.0000),
        ([50.0, -1.1848, -84.8006], [50.0, 0.0, -82.7485], 1.0000),
        ([50.0, -0.9009, -85.5211], [50.0, 0.0, -82.7485], 1.0000),
        ([50.0, 0.0, 0.0], [50.0, -1.0, 2.0], 2.3669),
        ([50.0, -1.0, 2.0], [50.0, 0.0, 0.0], 2.3669),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0009], 7.1792),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0010], 7.1792),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0011], 7.2195),
        ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0012], 7.2195),
        ([50.0, -0.0010, 2.4900], [50.0, 0.0009, -2.4900], 4.8045),
        ([50.0, -0.0010, 2.4900], [50.0, 0.0010, -2.4900], 4.8045),
        ([50.0, -0.0010, 2.4900], [50.0, 0.0011, -2.4900], 4.7461),
        ([50.0, 2.5, 0.0], [50.0, 0.0, -2.5], 4.3065),
        ([50.0, 2.5, 0.0], [73.0, 25.0, -18.0], 27.1492),
        ([50.0, 2.5, 0.0], [61.0, -5.0, 29.0], 22.8977),
        ([50.0, 2.5, 0.0], [56.0, -27.0, -3.0], 31.9030),
        ([50.0, 2.5, 0.0], [58.0, 24.0, 15.0], 19.4535),
        ([50.0, 2.5, 0.0], [50.0, 3.1736, 0.5854], 1.0000),
        ([50.0, 2.5, 0.0], [50.0, 3.2972, 0.0], 1.0000),
        ([50.0, 2.5, 0.0], [50.0, 1.8634, 0.5757], 1.0000),
        ([50.0, 2.5, 0.0], [50.0, 3.2592, 0.3350], 1.0000),
        ([60.2574, -34.0099, 36.2677], [60.4626, -34.1751, 39.4387], 1.2644),
        ([63.0109, -31.0961, -5.8663], [62.8187, -29.7946, -4.0864], 1.2630),
        ([61.2901, 3.7196, -5.3901], [61.4292, 2.2480, -4.9620], 1.8731),
        ([35.0831, -44.1164, 3.7933], [35.0232, -40.0716, 1.5901], 1.8645),
        ([22.7233, 20.0904, -46.6940], [23.0331, 14.9730, -42.5619], 2.0373),
        ([36.4612, 47.8580, 18.3852], [36.2715, 50.5065, 21.2231], 1.4146),
        ([90.8027, -2.0831, 1.4410], [91.1528, -1.6435, 0.0447], 1.4441),
        ([90.9257, -0.5406, -0.9208], [88.6381, -0.8985, -0.7239], 1.5381),
        ([6.7747, -0.2908, -2.4247], [5.8714, -0.0985, -2.2286], 0.6377),
        ([2.0776, 0.0795, -1.1350], [0.9033, -0.0636, -0.5514], 0.9082),
    ];
    for (a, b, expected) in pairs {
        for found in [ciede2000(a, b), ciede2000(b, a)] {
            assert!(
                (found - expected).abs() < 1e-4,
                "{found} for {expected}: {a:?} {b:?}"
            );
        }
    }
}

#[test]
fn scores_tell_what_is_different() {
    let picture = |color: [u8; 3]| PixelBuf {
        width: 900,
        height: 600,
        rgb: color.repeat(900 * 600),
    };
    // The same orange, in Display P3 and in sRGB.
    let same = compare(&picture([190, 133, 73]), &picture([200, 130, 60]));
    assert!(same.median < 0.5 && same.p95 < 0.5, "{same:?}");
    assert!(same.brightness.abs() < 0.3 && same.cast < 0.8, "{same:?}");
    let brighter = compare(&picture([140; 3]), &picture([120; 3]));
    assert!((7.0..9.0).contains(&brighter.brightness), "{brighter:?}");
    assert!(brighter.cast < 0.1 && brighter.median > 5.0, "{brighter:?}");
    // A signature at the bottom does not count.
    let mut signed = picture([120; 3]);
    for y in 530..590 {
        for x in 320..580 {
            signed.rgb[(y * 900 + x) * 3..][..3].fill(255);
        }
    }
    let score = compare(&picture([120; 3]), &signed);
    assert!(score.p95 < 1.0, "{score:?}");
}

fn mean(scores: &[Score], value: impl Fn(&Score) -> f64) -> f64 {
    scores.iter().map(value).sum::<f64>() / scores.len() as f64
}

/// How many photos of each camera the comparison needs at least, and how many
/// of them with a lens that has a value. Lower these only on purpose.
const FEWEST: usize = 8;

#[test]
#[ignore = "needs CULLER_EXPORTS"]
fn developed_photos_are_close_to_lightroom() {
    let shots = shots::shots();
    let pool = pool();
    let mut problems = Vec::new();
    let mut scores = [Vec::new(), Vec::new()];
    let mut known_lenses = [0, 0];
    let line = |name: &str, new: Score, quick: Score| {
        println!(
            "{name:<4} {:5.2} {:5.2} {:+6.2} {:5.2} {:+6.1}   quick {:5.2} {:5.2}",
            new.median, new.p95, new.brightness, new.cast, new.saturation, quick.median, quick.p95
        );
    };
    for (shot, label) in shots.iter().zip(shots::labels(&shots)) {
        let export = shot.export();
        let (quick, full_size) = shot.quick(&pool, Want::Preview { min_edge: 4000 }, 2500);
        let sensor = shot.sensor(&pool, full_size, 2500);
        let has_lens = corner_light(&sensor.model, &sensor.lens) > 0.0;
        let new = compare(&shot.develop(&sensor, 2500), &export);
        let quick = compare(&quick, &export);
        line(&label, new, quick);
        if new.median > 3.2 || new.p95 > 9.5 || new.median >= quick.median {
            problems.push(format!("{label}: {new:?}, quick {quick:?}"));
        }
        scores[usize::from(shot.is_canon)].push((new, quick));
        known_lenses[usize::from(shot.is_canon)] += usize::from(has_lens);
    }
    for ((scores, name), lenses) in scores.iter().zip(["Fuji", "Canon"]).zip(known_lenses) {
        let (new, quick): (Vec<_>, Vec<_>) = scores.iter().copied().unzip();
        let count = new.len();
        println!("{count} photos of {name}, {lenses} with a known lens");
        assert!(count >= FEWEST && lenses >= FEWEST, "too few of {name}");
        let means = |scores: &[Score]| Score {
            median: mean(scores, |s| s.median),
            p95: mean(scores, |s| s.p95),
            brightness: mean(scores, |s| s.brightness.abs()),
            cast: mean(scores, |s| s.cast),
            saturation: mean(scores, |s| s.saturation.abs()),
        };
        let new = means(&new);
        line(name, new, means(&quick));
        if new.median > 1.9
            || new.p95 > 6.5
            || new.brightness > 1.5
            || new.cast > 1.6
            || new.saturation > 5.0
        {
            problems.push(format!("{name}: {new:?}"));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The scores above average fine detail away. Here it is all that counts.
#[test]
#[ignore = "needs CULLER_EXPORTS"]
fn developed_photos_are_as_sharp_as_from_lightroom() {
    let shots = shots::shots();
    let pool = pool();
    let mut finest = [vec![], vec![]];
    println!("Detail of 1 to 2, 2 to 4 and 4 to 8 pixels, as a part of the export's");
    for (shot, label) in shots.iter().zip(shots::labels(&shots)) {
        let export = shot.export();
        let edge = export.width.max(export.height);
        let (quick, full_size) = shot.quick(&pool, shot.enough(&pool, edge), edge);
        let new = shot.develop(&shot.sensor(&pool, full_size, edge), edge);
        let show = |name, picture: &PixelBuf| {
            let [ours, theirs] = detail::detail(picture, &export);
            let part = |a: detail::Bands, b: detail::Bands| [0, 1, 2].map(|i| a[i] / b[i]);
            let edges = part(ours.edges, theirs.edges);
            let outlines = part(ours.outlines, theirs.outlines);
            let flat = part(ours.flat, theirs.flat);
            println!("{label} {name:<5} edges {edges:.2?} outlines {outlines:.2?} flat {flat:.2?}");
            (edges, outlines, flat, theirs.flat)
        };
        let (edges, outlines, flat, export_flat) = show("new", &new);
        show("quick", &quick);
        finest[usize::from(shot.is_canon)].push(edges[0]);
        assert!(outlines.iter().all(|&v| v < 1.1), "{label} has outlines");
        // Less than half a level of lightness is not seen.
        assert!(export_flat[0] < 0.5 || flat[0] < 1.6, "{label} has grain");
    }
    for camera in finest.iter().filter(|camera| !camera.is_empty()) {
        let mean = camera.iter().sum::<f64>() / camera.len() as f64;
        println!("mean of the finest detail at edges {mean:.2}");
        assert!(mean > 0.8, "{mean}");
    }
}
