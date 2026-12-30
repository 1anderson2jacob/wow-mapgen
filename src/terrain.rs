//! Turns a spec into ground: height, slope and textures at any point.

use crate::spec::{Feature, MapSpec};

/// The ground described by a spec, or the part of it relevant to some area.
pub struct Terrain<'a> {
    spec: &'a MapSpec,
    features: Vec<(&'a str, &'a Feature)>,
}

impl<'a> Terrain<'a> {
    pub fn new(spec: &'a MapSpec) -> Self {
        let features = spec.features.iter().map(|(id, f)| (id.as_str(), f));
        Self {
            spec,
            features: features.collect(),
        }
    }

    /// Leaves out features that can't matter within `radius` of a point, which
    /// makes sampling a small area quick on a map with many features.
    pub fn near(&self, x: f64, y: f64, radius: f64) -> Self {
        let reaches = |f: &Feature| match f {
            Feature::Hill(h) => (h.at[0] - x).hypot(h.at[1] - y) <= h.radius + radius,
            Feature::Ridge(r) => along(&r.points, x, y).0 <= r.width / 2.0 + radius,
            Feature::Level(l) => along(&l.points, x, y).0 <= l.width / 2.0 + l.edge + radius,
            Feature::Paint(p) => beyond(&p.area, &p.points, p.width, x, y) <= p.edge + radius,
            Feature::Noise(_) => true,
            Feature::Water(_) | Feature::Object(_) | Feature::Building(_) | Feature::Scatter(_) => {
                false
            }
        };
        let features = self.features.iter().filter(|(_, f)| reaches(f));
        Self {
            spec: self.spec,
            features: features.copied().collect(),
        }
    }

    pub fn height(&self, x: f64, y: f64) -> f64 {
        self.features
            .iter()
            .fold(self.spec.base_height, |h, (_, f)| h + effect(f, x, y, h))
    }

    /// What each feature does to the ground here, in yards, skipping the ones
    /// that do nothing.
    pub fn effects(&self, x: f64, y: f64) -> Vec<(&'a str, f64)> {
        let mut h = self.spec.base_height;
        let mut out = Vec::new();
        for (id, f) in &self.features {
            let change = effect(f, x, y, h);
            h += change;
            if change != 0.0 {
                out.push((*id, change));
            }
        }
        out
    }

    /// Height gained per yard going north and going west.
    pub fn gradient(&self, x: f64, y: f64) -> (f64, f64) {
        (
            (self.height(x + 1.0, y) - self.height(x - 1.0, y)) / 2.0,
            (self.height(x, y + 1.0) - self.height(x, y - 1.0)) / 2.0,
        )
    }

    /// How much of each texture shows here. Shares add up to 1, and the base
    /// texture always comes first.
    pub fn textures(&self, x: f64, y: f64) -> Vec<(&'a str, f64)> {
        let mut shares = vec![];
        self.textures_into(x, y, &mut shares);
        shares
    }

    /// Like `textures`, but reuses a list. Painting a tile asks a million
    /// times, and making a list for each made threads wait for each other.
    pub fn textures_into(&self, x: f64, y: f64, shares: &mut Vec<(&'a str, f64)>) {
        shares.clear();
        shares.push((self.spec.base_texture.as_str(), 1.0));
        let mut slope = None;
        for (_, f) in &self.features {
            let Feature::Paint(p) = f else { continue };
            let mut cover = p.strength;
            cover *= falloff(beyond(&p.area, &p.points, p.width, x, y), 0.0, p.edge);
            if let Some([from, to]) = p.slope
                && cover > 0.0
            {
                let slope = *slope.get_or_insert_with(|| {
                    let (north, west) = self.gradient(x, y);
                    north.hypot(west).atan().to_degrees()
                });
                cover *= 1.0 - falloff(slope, from, to);
            }
            for (_, share) in shares.iter_mut() {
                *share *= 1.0 - cover;
            }
            match shares.iter_mut().find(|(t, _)| *t == p.texture) {
                Some((_, share)) => *share += cover,
                None => shares.push((&p.texture, cover)),
            }
        }
    }
}

/// How much a feature changes the ground at a point where it is at height `h`.
fn effect(feature: &Feature, x: f64, y: f64, h: f64) -> f64 {
    match feature {
        Feature::Hill(f) => {
            f.height * falloff((f.at[0] - x).hypot(f.at[1] - y), f.flat_radius, f.radius)
        }
        Feature::Ridge(f) => {
            f.height * falloff(along(&f.points, x, y).0, f.flat_width / 2.0, f.width / 2.0)
        }
        Feature::Level(f) => {
            let (distance, z) = along(&f.points, x, y);
            (z - h) * falloff(distance, f.width / 2.0, f.width / 2.0 + f.edge)
        }
        Feature::Noise(f) => f.height * noise(x / f.scale, y / f.scale, f.seed.unwrap_or(0)),
        Feature::Paint(_)
        | Feature::Water(_)
        | Feature::Object(_)
        | Feature::Building(_)
        | Feature::Scatter(_) => 0.0,
    }
}

/// 1 up to `full`, 0 from `zero` on, and a smooth curve in between.
pub fn falloff(d: f64, full: f64, zero: f64) -> f64 {
    if d <= full {
        1.0
    } else if d >= zero {
        0.0
    } else {
        let t = (d - full) / (zero - full);
        1.0 - t * t * (3.0 - 2.0 * t)
    }
}

/// Yards from a point to the area or strip that limits a feature, 0 within it.
pub fn beyond(
    area: &Option<Vec<[f64; 2]>>,
    points: &Option<Vec<[f64; 2]>>,
    width: f64,
    x: f64,
    y: f64,
) -> f64 {
    if let Some(corners) = area {
        // Inside if a line going east crosses the outline an odd number of times.
        let (mut inside, mut nearest) = (false, f64::INFINITY);
        for (i, b) in corners.iter().enumerate() {
            let a = &corners[(i + corners.len() - 1) % corners.len()];
            if (a[0] > x) != (b[0] > x) && y > a[1] + (x - a[0]) / (b[0] - a[0]) * (b[1] - a[1]) {
                inside = !inside;
            }
            nearest = nearest.min(along(&[*a, *b], x, y).0);
        }
        return if inside { 0.0 } else { nearest };
    }
    match points {
        Some(points) => (along(points, x, y).0 - width / 2.0).max(0.0),
        None => 0.0,
    }
}

/// Distance to a line through `points`, and the third coordinate (0 if there is
/// none) at the closest spot on it.
pub fn along<const N: usize>(points: &[[f64; N]], x: f64, y: f64) -> (f64, f64) {
    let z = |p: &[f64; N]| p.get(2).copied().unwrap_or(0.0);
    let first = &points[0];
    let mut best = ((first[0] - x).hypot(first[1] - y), z(first));
    for pair in points.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length = dx * dx + dy * dy;
        let t = if length > 0.0 {
            (((x - a[0]) * dx + (y - a[1]) * dy) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let d = (a[0] + t * dx - x).hypot(a[1] + t * dy - y);
        if d < best.0 {
            best = (d, z(a) + t * (z(b) - z(a)));
        }
    }
    best
}

/// Smooth random bumps between -1 and 1: three layers, each half the size and
/// strength of the one before.
pub fn noise(x: f64, y: f64, seed: u32) -> f64 {
    let mut sum = 0.0;
    for (octave, strength) in [(0u32, 4.0), (1, 2.0), (2, 1.0)] {
        let size = f64::from(1 << octave);
        sum += strength * bumps(x * size, y * size, u64::from(seed) << 2 | u64::from(octave));
    }
    sum / 7.0
}

/// Random values at whole coordinates, blended smoothly in between.
fn bumps(x: f64, y: f64, seed: u64) -> f64 {
    let corner = |dx: f64, dy: f64| {
        let (cx, cy) = (
            (x.floor() + dx) as i64 as u64,
            (y.floor() + dy) as i64 as u64,
        );
        let hash = mix(mix(mix(seed) ^ cx) ^ cy);
        (hash >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    };
    let ease = |t: f64| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v) = (ease(x - x.floor()), ease(y - y.floor()));
    let south = corner(0.0, 0.0) * (1.0 - v) + corner(0.0, 1.0) * v;
    let north = corner(1.0, 0.0) * (1.0 - v) + corner(1.0, 1.0) * v;
    south * (1.0 - u) + north * u
}

/// SplitMix64, a standard bit mixer.
pub fn mix(v: u64) -> u64 {
    let v = v.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let v = (v ^ (v >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let v = (v ^ (v >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    v ^ (v >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(features: serde_json::Value) -> MapSpec {
        let mut spec: MapSpec = serde_json::from_value(json!({
            "id": 900, "name": "Test", "tiles": [[31, 33]], "base_height": 10,
            "base_texture": "tileset/grass.blp"
        }))
        .unwrap();
        for f in features.as_array().unwrap() {
            spec.add(serde_json::from_value(f.clone()).unwrap());
        }
        spec
    }

    #[test]
    fn features_apply_in_order() {
        let hill = json!({"kind": "hill", "at": [0, 0], "height": 30, "radius": 50});
        let pad = json!({"kind": "level", "points": [[0, 0, 5]], "width": 20, "edge": 10});
        let pad_last = spec(json!([hill, pad]));
        let hill_last = spec(json!([pad, hill]));
        assert_eq!(Terrain::new(&pad_last).height(0.0, 0.0), 5.0);
        assert_eq!(Terrain::new(&hill_last).height(0.0, 0.0), 35.0);
        assert_eq!(Terrain::new(&pad_last).height(60.0, 0.0), 10.0);
    }

    #[test]
    fn a_ramp_climbs_evenly() {
        let s = spec(json!([{
            "kind": "level", "points": [[0, 0, 0], [100, 0, 50]], "width": 10, "edge": 5}]));
        assert_eq!(Terrain::new(&s).height(50.0, 4.0), 25.0);
    }

    #[test]
    fn near_gives_the_same_ground() {
        let s = spec(json!([
            {"kind": "hill", "at": [40, 0], "height": 30, "radius": 50},
            {"kind": "noise", "height": 4, "scale": 40, "seed": 7},
            {"kind": "ridge", "points": [[-90, -90], [-90, 90]], "height": 9, "width": 90},
            {"kind": "hill", "at": [900, 0], "height": 30, "radius": 50}
        ]));
        let whole = Terrain::new(&s);
        let part = whole.near(0.0, 0.0, 20.0);
        assert_eq!(part.features.len(), 2);
        for i in 0..100 {
            let (x, y) = (f64::from(i % 10) * 2.0 - 9.0, f64::from(i / 10) * 2.0 - 9.0);
            assert_eq!(whole.height(x, y), part.height(x, y));
        }
    }

    #[test]
    fn noise_stays_in_range_and_follows_its_seed() {
        let values: Vec<f64> = (0..5000)
            .map(|i| noise(f64::from(i) * 0.37 - 900.0, f64::from(i) * 0.11, 3))
            .collect();
        assert!(values.iter().all(|v| v.abs() <= 1.0));
        assert!(values.iter().any(|v| *v > 0.5) && values.iter().any(|v| *v < -0.5));
        assert_ne!(noise(1.5, 2.5, 3), noise(1.5, 2.5, 4));
    }

    #[test]
    fn an_area_has_an_inside_and_an_edge() {
        // An L shape, so that the corner at 10, 10 points inwards.
        let area = [[0, 0], [30, 0], [30, 10], [10, 10], [10, 30], [0, 30]];
        let area = Some(area.map(|p| p.map(f64::from)).to_vec());
        let at = |x, y| beyond(&area, &None, 0.0, x, y);
        assert_eq!(
            (at(5.0, 5.0), at(25.0, 5.0), at(5.0, 25.0)),
            (0.0, 0.0, 0.0)
        );
        assert_eq!(
            (at(20.0, 20.0), at(-3.0, 5.0), at(33.0, -4.0)),
            (10.0, 3.0, 5.0)
        );
    }

    #[test]
    fn later_paint_covers_earlier_paint() {
        let s = spec(json!([
            {"kind": "paint", "texture": "tileset/rock.blp", "strength": 0.5},
            {"kind": "paint", "texture": "tileset/road.blp",
                        "points": [[0, 0]], "width": 10, "edge": 5}
        ]));
        let t = Terrain::new(&s);
        assert_eq!(
            t.textures(99.0, 0.0)[..2],
            [("tileset/grass.blp", 0.5), ("tileset/rock.blp", 0.5)]
        );
        assert_eq!(t.textures(0.0, 0.0)[2], ("tileset/road.blp", 1.0));
    }
}
