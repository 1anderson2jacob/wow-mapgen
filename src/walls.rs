//! Finds objects that stand partly inside a wall of a building.
//!
//! An object is taken as the box around its solid parts. From the middle of that
//! box, lines go out to each of its four sides, at several heights. Where one
//! meets a wall, the rest of it is inside or behind that wall.

use crate::{
    ground::WALKABLE,
    model::{Placed, Point},
};

/// How deep is too deep: this many yards, or this share of the object's size if
/// that is less, but not less than `LEAST`. In stock buildings, 5% of the
/// furniture on floors goes deeper, mostly round or crooked things.
const DEEP: f64 = 0.5;
const SHARE: f64 = 0.3;
const LEAST: f64 = 0.2;
/// Lower than this, there are steps and skirting boards, in yards.
const LOW: f64 = 0.3;
/// Room to leave when moving something away from a wall, in yards.
const GAP: f64 = 0.05;
/// Where the lines go, as shares of the box: up, and to either side.
const HEIGHTS: [f64; 4] = [0.1, 0.35, 0.65, 0.95];
const ACROSS: [f64; 5] = [-0.8, -0.4, 0.0, 0.4, 0.8];

/// The four sides of an object: name, axis and direction.
const SIDES: [(&str, usize, f64); 4] = [
    ("front", 0, 1.0),
    ("back", 0, -1.0),
    ("left side", 1, 1.0),
    ("right side", 1, -1.0),
];

/// An object that is partly inside a wall.
#[derive(Debug)]
pub struct Stuck {
    /// The side that goes in deepest.
    pub side: &'static str,
    pub yards: f64,
    /// Where it would be free of that building's walls, if moving it straight
    /// away from this one is enough.
    pub free: Option<[f64; 2]>,
}

/// Whether an object is stuck in a wall of a building.
pub fn stuck(object: &Placed, building: &Placed) -> Option<Stuck> {
    let (side, yards, away) = deepest(object, building)?;
    let step = yards + GAP;
    let mut moved = object.clone();
    moved.at[0] += step * away[0];
    moved.at[1] += step * away[1];
    // Rounded as it is shown, to be sure that this very place is free.
    let place = [moved.at[0], moved.at[1]].map(|v| (v * 100.0).round() / 100.0);
    [moved.at[0], moved.at[1]] = place;
    Some(Stuck {
        side,
        yards,
        free: deepest(&moved, building).is_none().then_some(place),
    })
}

/// The side that is too deep in a wall, how deep, and the way out.
fn deepest(object: &Placed, building: &Placed) -> Option<(&'static str, f64, [f64; 2])> {
    let corners = object.model.solid.iter().flatten();
    let first = *object.model.solid.first()?.first()?;
    let [lo, hi] = corners.fold([first; 2], |[lo, hi], p| {
        [
            [0, 1, 2].map(|i| lo[i].min(p[i])),
            [0, 1, 2].map(|i| hi[i].max(p[i])),
        ]
    });
    // Everything in the building's own axes, so that its walls stay as they are.
    let (turn, to_building) = (object.turn(), building.turn());
    let local = |p: Point| {
        let p = object.to_world(turn, p);
        to_building.undo([0, 1, 2].map(|i| p[i] - building.at[i]))
    };
    let ends: Vec<Point> = (0..8)
        .map(|i| {
            local([0, 1, 2].map(|axis| {
                if i >> axis & 1 == 0 {
                    lo[axis]
                } else {
                    hi[axis]
                }
            }))
        })
        .collect();
    let least = [0, 1, 2].map(|i| ends.iter().fold(f64::INFINITY, |v, p| v.min(p[i])));
    let most = [0, 1, 2].map(|i| ends.iter().fold(f64::NEG_INFINITY, |v, p| v.max(p[i])));
    let own = &building.model.solid[..building.model.walls];
    let near: Vec<&[Point; 3]> = own
        .iter()
        .filter(|t| {
            (0..3).all(|i| t.iter().any(|p| p[i] >= least[i]) && t.iter().any(|p| p[i] <= most[i]))
        })
        .filter(|t| is_wall(t, to_building.undo([0.0, 0.0, 1.0])))
        .collect();
    if near.is_empty() {
        return None;
    }

    let middle = [0, 1].map(|i| (lo[i] + hi[i]) / 2.0);
    let half = [0, 1].map(|i| (hi[i] - lo[i]) / 2.0);
    let mut worst: Option<(&str, f64, [f64; 2])> = None;
    for (name, axis, sign) in SIDES {
        let reach = half[axis] * object.scale;
        let limit = DEEP.min((2.0 * reach * SHARE).max(LEAST));
        for up in HEIGHTS.map(|share| lo[2] + share * (hi[2] - lo[2])) {
            if up * object.scale < LOW {
                continue;
            }
            for across in ACROSS {
                let mut from = [middle[0], middle[1], up];
                from[1 - axis] += across * half[1 - axis];
                let mut to = from;
                to[axis] += sign * half[axis];
                let (a, b) = (local(from), local(to));
                let hits = near.iter().filter_map(|t| crossing(t, a, b));
                let first = hits.fold(1.0, f64::min);
                let depth = (1.0 - first) * reach;
                if depth > limit && worst.is_none_or(|w| depth > w.1) {
                    let mut out = [0.0; 3];
                    out[axis] = -sign;
                    let [x, y, _] = turn.apply(out);
                    worst = Some((name, depth, [x, y]));
                }
            }
        }
    }
    worst
}

/// Whether a triangle is too steep to stand on. `up` is in its own axes.
fn is_wall([a, b, c]: &[Point; 3], up: Point) -> bool {
    let normal = cross(between(a, b), between(a, c));
    let along = dot(normal, up).abs();
    let length = dot(normal, normal).sqrt();
    length > 0.0 && (along / length).min(1.0).acos().to_degrees() >= WALKABLE
}

/// How far along a line it meets a triangle, from 0 to 1.
fn crossing([a, b, c]: &[Point; 3], from: Point, to: Point) -> Option<f64> {
    let (u, v, way) = (between(a, b), between(a, c), between(&from, &to));
    let h = cross(way, v);
    let size = dot(u, h);
    if size.abs() < 1e-12 {
        return None;
    }
    let start = between(a, &from);
    let s = dot(start, h) / size;
    let k = cross(start, u);
    let (t, along) = (dot(way, k) / size, dot(v, k) / size);
    let inside = s >= 0.0 && t >= 0.0 && s + t <= 1.0;
    (inside && (0.0..=1.0).contains(&along)).then_some(along)
}

fn between(a: &Point, b: &Point) -> Point {
    [0, 1, 2].map(|i| b[i] - a[i])
}

fn dot(a: Point, b: Point) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Model;

    /// A plate that stands upright, or lies if `z` is one height.
    fn plate(a: Point, b: Point) -> Vec<[Point; 3]> {
        let (c, d) = if a[2] == b[2] {
            ([b[0], a[1], a[2]], [a[0], b[1], a[2]])
        } else {
            ([b[0], b[1], a[2]], [a[0], a[1], b[2]])
        };
        vec![[a, c, b], [a, b, d]]
    }

    /// A room 10 yards wide, with walls 10 yards out to the front and back.
    fn room() -> Model {
        let parts = [
            plate([-10.0, -5.0, 0.0], [10.0, 5.0, 0.0]),
            plate([10.0, -5.0, 0.0], [10.0, 5.0, 6.0]),
            plate([-10.0, -5.0, 0.0], [-10.0, 5.0, 6.0]),
            plate([-10.0, 5.0, 0.0], [10.0, 5.0, 6.0]),
            plate([-10.0, -5.0, 0.0], [10.0, -5.0, 6.0]),
        ];
        let mut model = Model::new([[-10.0, -5.0, 0.0], [10.0, 5.0, 6.0]], parts.concat());
        model.walls = model.solid.len();
        model
    }

    /// A shelf 4 yards long, 1 deep and 3 high.
    fn shelf() -> Model {
        let (lo, hi) = ([-2.0, -0.5, 0.0], [2.0, 0.5, 3.0]);
        Model::new([lo, hi], plate(lo, hi))
    }

    fn put(model: &Model, at: Point, facing: f64) -> Placed<'_> {
        Placed {
            id: "object-1".into(),
            unique: 1,
            path: "",
            model,
            at,
            facing,
            lean: [0.0; 2],
            scale: 1.0,
            building: None,
            room: None,
        }
    }

    #[test]
    fn a_shelf_in_the_wall_is_told_where_it_fits() {
        let (room, shelf) = (room(), shelf());
        for facing in [0.0, 33.0, 180.0] {
            let mut house = put(&room, [100.0, 200.0, 20.0], facing);
            house.building = Some(0);
            let turn = house.turn();
            // Its front is 1.2 yards past the front wall.
            let at = |p: Point| house.to_world(turn, p);
            let found = stuck(&put(&shelf, at([9.2, 0.0, 0.0]), facing), &house).unwrap();
            assert_eq!(found.side, "front");
            assert!((found.yards - 1.2).abs() < 1e-6, "{found:?}");
            let free = found.free.unwrap();
            let there = put(&shelf, [free[0], free[1], 20.0], facing);
            assert!(stuck(&there, &house).is_none());
            let want = at([7.95, 0.0, 0.0]);
            assert!((free[0] - want[0]).hypot(free[1] - want[1]) < 0.02);
            // Turned along the wall, it fits.
            let along = put(&shelf, at([9.2, 0.0, 0.0]), facing + 90.0);
            assert!(stuck(&along, &house).is_none());
            // It is too long to stand across, 1.6 yards from either wall.
            let mut long = put(&shelf, at([0.0, 0.0, 0.0]), facing + 90.0);
            long.scale = 3.3;
            assert!(stuck(&long, &house).unwrap().free.is_none());
        }
    }

    #[test]
    fn touching_a_wall_or_a_table_is_fine() {
        let (mut room, shelf) = (room(), shelf());
        let near = put(&shelf, [8.3, 0.0, 0.0], 0.0);
        assert!(stuck(&near, &put(&room, [0.0; 3], 0.0)).is_none());
        // Furniture of the building isn't a wall.
        room.solid.extend(plate([7.0, -5.0, 0.0], [7.0, 5.0, 6.0]));
        let near = put(&shelf, [7.0, 0.0, 0.0], 0.0);
        assert!(stuck(&near, &put(&room, [0.0; 3], 0.0)).is_none());
        // What nobody bumps into doesn't count either.
        let picture = Model::new([[-2.0; 3], [2.0; 3]], vec![]);
        let inside = put(&picture, [10.0, 0.0, 0.0], 0.0);
        assert!(stuck(&inside, &put(&room, [0.0; 3], 0.0)).is_none());
    }
}
