//! Where players can go: the separate regions of the map, and routes.
//!
//! A spot is a cell of open ground, or a node of `Floors` counted on from the
//! last cell. Cells that are split into columns are no place to be. They only
//! stand for whatever is solid there when a blocked route has to be described.

use super::{
    CELL, Cell, Ground, RUN_SPEED, SMALL, SWIM_SPEED, flat_distance,
    floors::{COLUMN, State},
};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
};

pub type Spot = usize;

/// How far from a floor a given height may be, in yards.
pub const REACH: f64 = 2.0;
/// The ground floor of a building is at most this far above the ground.
const GROUND_FLOOR: f64 = 5.0;

/// A connected area a player can walk and swim around in.
pub struct Region {
    pub square_yards: f64,
    /// How much of that is water to swim in.
    pub swimming: f64,
    /// Whether it has any open ground. If not, it is a floor or a roof that
    /// can't be reached.
    pub outside: bool,
    /// A spot well inside it, on foot and in the open if there is one.
    pub inside: [f64; 2],
}

/// One of the places to stand above each other at a point.
pub struct Floor {
    pub z: f64,
    /// 0 if there is no room to stand.
    pub region: u32,
    /// Whether players can get there from outside.
    pub reached: bool,
    pub state: State,
    /// Index of the object it belongs to. None for the ground.
    pub owner: Option<usize>,
    pub roofed: bool,
}

pub struct Route {
    /// Corners of the path, start and end included.
    pub points: Vec<Stop>,
    pub yards: f64,
    /// How much of that is swum.
    pub swum: f64,
    /// Stretches that can't be crossed. Empty if the route works.
    pub blocked: Vec<Barrier>,
}

pub struct Stop {
    pub at: [f64; 3],
    /// Whether players swim there. Then the height is that of the surface.
    pub swims: bool,
    /// Index of the building whose floor it is.
    pub on: Option<usize>,
}

/// Where the shortest way through is blocked.
pub struct Barrier {
    pub from: [f64; 2],
    pub to: [f64; 2],
    /// The last height before it and the first after it, at a building.
    pub heights: Option<[f64; 2]>,
    pub steepest: f64,
    /// Indices of objects in the way.
    pub objects: Vec<usize>,
    /// Ids of lava in the way, and of water if swimming isn't allowed.
    pub water: Vec<String>,
}

/// Makes crossing blocked ground a last resort.
const BLOCKED: f64 = 1000.0;

impl Ground {
    fn node(&self, spot: Spot) -> Option<usize> {
        spot.checked_sub(self.cells.len())
    }

    pub(super) fn spot_of(&self, node: usize) -> Spot {
        self.cells.len() + node
    }

    fn place(&self, spot: Spot) -> [f64; 2] {
        match self.node(spot) {
            Some(node) => self.floors.position(self, node),
            None => self.position(spot),
        }
    }

    /// Where a player's feet are.
    fn level(&self, spot: Spot) -> f64 {
        match self.node(spot) {
            Some(node) => f64::from(self.floors.nodes[node].z),
            None => {
                let [x, y] = self.position(spot);
                self.feet(x, y).expect("cells lie on tiles")
            }
        }
    }

    fn swims(&self, spot: Spot) -> bool {
        match self.node(spot) {
            Some(node) => self.floors.nodes[node].state == State::Swim,
            None => self.cells[spot] == Cell::Swim,
        }
    }

    /// Whether a player can be at a spot, on foot or, if `swim`, swimming.
    fn passable(&self, spot: Spot, swim: bool) -> bool {
        match self.node(spot) {
            Some(node) => match self.floors.nodes[node].state {
                State::Free => true,
                State::Swim => swim,
                State::Tight | State::Lava => false,
            },
            None if self.floors.has(spot) => false,
            None => match self.cells[spot] {
                Cell::Free => true,
                Cell::Swim => swim,
                _ => false,
            },
        }
    }

    /// Calls `visit` with every passable spot one step away. A diagonal step
    /// needs both spots beside it.
    fn steps(&self, spot: Spot, swim: bool, mut visit: impl FnMut(Spot)) {
        let free = |s: Spot| self.passable(s, swim);
        let Some(node) = self.node(spot) else {
            const SIDES: [(isize, isize); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
            let mut open = [false; 4];
            for (side, (down, right)) in SIDES.into_iter().enumerate() {
                let Some(next) = self.next_cell(spot, down, right) else {
                    continue;
                };
                if self.floors.has(next) {
                    let visit = |node| {
                        let next = self.spot_of(node);
                        if free(next) {
                            visit(next);
                        }
                    };
                    self.floors.along(self, next, (down, right), visit);
                } else if free(next) {
                    open[side] = true;
                    visit(next);
                }
            }
            for (a, down) in [(0, -1), (1, 1)] {
                for (b, right) in [(2, -1), (3, 1)] {
                    if open[a]
                        && open[b]
                        && let Some(next) = self.next_cell(spot, down, right)
                        && free(next)
                    {
                        visit(next);
                    }
                }
            }
            return;
        };
        let mut cells = vec![];
        let to_node = |next: usize, past: Option<[usize; 2]>| {
            let clear = |node: usize| free(self.spot_of(node));
            if clear(next) && past.is_none_or(|p| p.into_iter().all(clear)) {
                visit(self.spot_of(next));
            }
        };
        self.floors
            .links(self, node, to_node, |cell| cells.push(cell));
        cells.into_iter().filter(|c| free(*c)).for_each(visit);
    }

    pub(super) fn find_regions(&mut self) {
        let spots = self.cells.len() + self.floors.nodes.len();
        let mut seen = vec![false; spots];
        let mut found: Vec<(bool, Vec<Spot>)> = vec![];
        // Cells first, so a region without any can't be reached from outside.
        for start in 0..spots {
            if seen[start] || !self.passable(start, true) {
                continue;
            }
            seen[start] = true;
            let mut members = vec![start];
            let mut next = 0;
            while next < members.len() {
                let here = members[next];
                self.steps(here, true, |spot| {
                    if !seen[spot] {
                        seen[spot] = true;
                        members.push(spot);
                    }
                });
                next += 1;
            }
            // The hollow inside of a trunk or a rock is not a place to walk.
            let only_cells = members.iter().all(|s| self.node(*s).is_none());
            let small = (members.len() as f64) * CELL * CELL < SMALL;
            if only_cells
                && let Some((object, alone)) = self.enclosing(&members)
                && (small || alone)
            {
                for cell in members {
                    self.cells[cell] = Cell::Solid;
                    self.blockers.insert(cell, object);
                }
                continue;
            }
            found.push((self.node(start).is_none(), members));
        }
        let area = |members: &[Spot]| members.iter().map(|s| self.area(*s)).sum::<f64>();
        let mut found: Vec<_> = found
            .into_iter()
            .map(|(outside, members)| (outside, area(&members), members))
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
        self.regions_at = vec![0; spots];
        self.regions = Vec::with_capacity(found.len());
        for (i, (outside, square_yards, members)) in found.into_iter().enumerate() {
            // The member closest to the average position.
            let mut sum = [0.0; 2];
            for &spot in &members {
                self.regions_at[spot] = i as u32 + 1;
                let p = self.place(spot);
                sum = [sum[0] + p[0], sum[1] + p[1]];
            }
            let middle = sum.map(|v| v / members.len() as f64);
            // Any spot on foot is better than any in the water, and any in the
            // open better than any at a building.
            let distance = |spot: &Spot| {
                let worse = f64::from(self.swims(*spot)) + f64::from(self.node(*spot).is_some());
                flat_distance(self.place(*spot), middle) + worse * 1e6
            };
            let nearest = members
                .iter()
                .map(|s| (distance(s), *s))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let swum = members.iter().filter(|s| self.swims(**s));
            self.regions.push(Region {
                square_yards,
                swimming: swum.map(|s| self.area(*s)).sum(),
                outside,
                inside: self.place(nearest.expect("a region has spots").1),
            });
        }
    }

    fn area(&self, spot: Spot) -> f64 {
        let side = if self.node(spot).is_some() {
            COLUMN
        } else {
            CELL
        };
        side * side
    }

    /// The object that shuts an area in, if nothing but solid parts surrounds
    /// it, and whether it does so alone.
    fn enclosing(&self, members: &[usize]) -> Option<(usize, bool)> {
        let mut found = None;
        for &member in members {
            let around: Vec<usize> = self.neighbours(member).map(|(cell, _)| cell).collect();
            // Fewer than eight means the edge of the map.
            let open = |c: &usize| {
                !self.floors.has(*c) && matches!(self.cells[*c], Cell::Steep | Cell::Lava)
            };
            if around.len() < 8 || around.iter().any(open) {
                return None;
            }
            for object in around.iter().filter_map(|c| self.in_the_way(*c)) {
                let (first, alone) = found.unwrap_or((object, true));
                found = Some((first, alone && first == object));
            }
        }
        found
    }

    /// The object that makes a cell impassable, if one does.
    fn in_the_way(&self, cell: usize) -> Option<usize> {
        self.floors
            .owner(cell)
            .or_else(|| self.blockers.get(&cell).copied())
    }

    /// Whether players can get to a region from open ground.
    pub(super) fn is_reached(&self, region: u32) -> bool {
        region > 0 && self.regions[region as usize - 1].outside
    }

    /// Every place to stand at a point, from the lowest. None away from
    /// buildings, where there is only the ground.
    pub fn floors_at(&self, x: f64, y: f64) -> Option<Vec<Floor>> {
        let nodes = self.floors.at(self, x, y)?;
        let floor = |i: usize| {
            let node = &self.floors.nodes[i];
            let near = self.floors.with_room(self, i);
            let region = self.regions_at[self.spot_of(near)];
            Floor {
                z: f64::from(node.z),
                region,
                reached: self.is_reached(region),
                state: node.state,
                owner: node.owner(),
                roofed: node.is_roofed(),
            }
        };
        Some(nodes.map(floor).collect())
    }

    /// The spot that a point means. With a height it is the floor closest to
    /// that. Without one it is ground level: the lowest floor near the ground
    /// that players can reach, or the lowest if they can't reach any.
    pub fn spot(&self, x: f64, y: f64, z: Option<f64>) -> Result<Spot, String> {
        let cell = self
            .cell_at(x, y)
            .ok_or_else(|| format!("{x}, {y} is not on the map"))?;
        let heights = |all: &[f64]| {
            let all: Vec<String> = all.iter().map(|z| format!("{z:.1}")).collect();
            all.join(", ")
        };
        let Some(nodes) = self.floors.at(self, x, y) else {
            let feet = self.feet(x, y).expect("cells lie on tiles");
            return match z {
                Some(z) if (z - feet).abs() > REACH => Err(format!(
                    "there is nothing to stand on at {x}, {y}, {z}, only at {}",
                    heights(&[feet])
                )),
                _ => Ok(cell),
            };
        };
        let all: Vec<f64> = nodes
            .clone()
            .map(|n| f64::from(self.floors.nodes[n].z))
            .collect();
        if all.is_empty() {
            return Err(format!("there is no room to stand at {x}, {y}"));
        }
        let off = |z: f64| move |n: &usize| (f64::from(self.floors.nodes[*n].z) - z).abs();
        let node = match z {
            Some(z) => {
                let nearest = nodes.min_by(|a, b| off(z)(a).total_cmp(&off(z)(b)));
                nearest.filter(|n| off(z)(n) <= REACH).ok_or_else(|| {
                    format!(
                        "there is nothing to stand on at {x}, {y}, {z}, only at {}",
                        heights(&all)
                    )
                })?
            }
            None => {
                let ground = self.height(x, y).expect("cells lie on tiles");
                let low = |n: &usize| {
                    let above = f64::from(self.floors.nodes[*n].z) - ground;
                    (-REACH..=GROUND_FLOOR).contains(&above)
                };
                let reached = |n: &usize| {
                    let near = self.floors.with_room(self, *n);
                    self.is_reached(self.regions_at[self.spot_of(near)])
                };
                let mut low = nodes.filter(low);
                let first = low.clone().find(reached).or_else(|| low.next());
                first.ok_or_else(|| {
                    format!(
                        "there is no room to stand on ground level at {x}, {y}, only at {}",
                        heights(&all)
                    )
                })?
            }
        };
        Ok(self.spot_of(self.floors.with_room(self, node)))
    }

    /// Number of the region that a spot is in, 0 if players can't be there.
    pub fn region_of(&self, spot: Spot) -> u32 {
        self.regions_at[spot]
    }

    /// Number of the region at a point on ground level, 0 if a player can't
    /// walk there. None off the map.
    pub fn region(&self, x: f64, y: f64) -> Option<u32> {
        self.cell_at(x, y)?;
        Some(self.spot(x, y, None).map_or(0, |s| self.regions_at[s]))
    }

    /// The object that blocks a point on ground level, if one does.
    pub fn blocker(&self, x: f64, y: f64) -> Option<usize> {
        let cell = self.cell_at(x, y)?;
        if self.floors.has(cell) && self.region(x, y) != Some(0) {
            return None;
        }
        self.in_the_way(cell)
    }

    /// Square yards that players can walk on, seen from above.
    pub fn walkable(&self) -> f64 {
        let cells = (0..self.cells.len()).filter(|c| self.passable(*c, false));
        let mut last = None;
        let mut columns = 0;
        for (i, node) in self.floors.nodes.iter().enumerate() {
            let here = self.floors.position(self, i);
            if node.state == State::Free
                && last != Some(here)
                && self.is_reached(self.regions_at[self.spot_of(i)])
            {
                last = Some(here);
                columns += 1;
            }
        }
        cells.count() as f64 * CELL * CELL + f64::from(columns) * COLUMN * COLUMN
    }

    /// How much of each object's floors players can get to.
    pub fn floor_sums(&self, objects: usize) -> Vec<super::floors::Sum> {
        let reached = |node| self.is_reached(self.regions_at[self.spot_of(node)]);
        self.floors.sums(objects, reached)
    }

    /// Quickest way between two spots, without jumping or dropping down, and
    /// swimming only if `swim`. If there is none, the way with the least
    /// blocked ground.
    pub fn route(&self, from: Spot, to: Spot, swim: bool) -> Result<Route, String> {
        let free = |s: Spot| self.passable(s, swim);
        // Regions count swimming, so in the same one there may still be no way.
        let maybe = free(from) && free(to) && self.regions_at[from] == self.regions_at[to];
        let path = maybe.then(|| self.search(from, to, swim, false)).flatten();
        let path = path
            .or_else(|| self.search(from, to, swim, true))
            .ok_or("the two points are on tiles that don't touch")?;
        let blocked = self.barriers(&path, swim);
        let path = if blocked.is_empty() {
            self.straighten(&path)
        } else {
            vec![from, to]
        };
        let length = |p: &[Spot]| flat_distance(self.place(p[0]), self.place(p[1]));
        let swum = path
            .windows(2)
            .filter(|p| p.iter().all(|s| self.swims(*s)))
            .map(length)
            .sum();
        Ok(Route {
            yards: path.windows(2).map(length).sum(),
            swum,
            points: path.iter().map(|s| self.stop(*s)).collect(),
            blocked,
        })
    }

    fn stop(&self, spot: Spot) -> Stop {
        let [x, y] = self.place(spot);
        let swims = self.swims(spot);
        let z = self.level(spot) + if swims { super::SWIM } else { 0.0 };
        let node = self.node(spot);
        Stop {
            at: [x, y, z],
            swims,
            on: node.and_then(|n| self.floors.nodes[n].owner()),
        }
    }

    /// The cheapest path. If `force`, it may cross what is blocked, at a price.
    fn search(&self, start: Spot, goal: Spot, swim: bool, force: bool) -> Option<Vec<Spot>> {
        let target = self.place(goal);
        let estimate = |s: Spot| flat_distance(self.place(s), target) / CELL;
        // A*, with costs in thousandths of a cell so they can be ordered.
        let key = |v: f64| (v * 1000.0) as u64;
        let mut cost: HashMap<Spot, f64> = HashMap::from([(start, 0.0)]);
        let mut came: HashMap<Spot, Spot> = HashMap::new();
        let mut open = BinaryHeap::from([(Reverse(key(estimate(start))), start)]);
        let mut done = vec![false; self.regions_at.len()];
        let mut next: Vec<(Spot, f64)> = vec![];
        while let Some((_, spot)) = open.pop() {
            if spot == goal {
                break;
            }
            if std::mem::replace(&mut done[spot], true) {
                continue;
            }
            let here = cost[&spot];
            let at = self.place(spot);
            next.clear();
            if self.passable(spot, swim) {
                self.steps(spot, swim, |s| {
                    let slowness = if self.swims(s) {
                        RUN_SPEED / SWIM_SPEED
                    } else {
                        1.0
                    };
                    next.push((s, flat_distance(at, self.place(s)) / CELL * slowness));
                });
            }
            if force {
                self.push_through(spot, |s| {
                    let up = (self.level(spot) - self.level(s)).abs();
                    let far = flat_distance(at, self.place(s)) + up;
                    next.push((s, (far / CELL).max(0.5) * BLOCKED));
                });
            }
            for &(s, step) in &next {
                let total = here + step;
                if !done[s] && cost.get(&s).is_none_or(|c| total < *c) {
                    cost.insert(s, total);
                    came.insert(s, spot);
                    open.push((Reverse(key(total + estimate(s))), s));
                }
            }
        }
        if start != goal && !came.contains_key(&goal) {
            return None;
        }
        let mut path = vec![goal];
        while let Some(previous) = came.get(path.last().expect("not empty")) {
            path.push(*previous);
        }
        path.reverse();
        Some(path)
    }

    /// Every spot next to one, whatever is in the way. At buildings, that leads
    /// through the cell that stands for its solid parts.
    fn push_through(&self, spot: Spot, mut visit: impl FnMut(Spot)) {
        match self.node(spot) {
            Some(node) => {
                visit(self.floors.cell(node));
                let to_node = |next, _: Option<[usize; 2]>| visit(self.spot_of(next));
                let mut cells = vec![];
                self.floors.links(self, node, to_node, |c| cells.push(c));
                cells.into_iter().for_each(visit);
            }
            None => {
                self.neighbours(spot).for_each(|(cell, _)| visit(cell));
                let nodes = self.floors.in_cell(spot);
                nodes.for_each(|node| visit(self.spot_of(node)));
            }
        }
    }

    fn barriers(&self, path: &[Spot], swim: bool) -> Vec<Barrier> {
        let mut out = vec![];
        let mut end = 0;
        for part in path.chunk_by(|a, b| self.passable(*a, swim) == self.passable(*b, swim)) {
            let start = end;
            end += part.len();
            if self.passable(part[0], swim) {
                continue;
            }
            let mut objects: Vec<usize> = part
                .iter()
                .filter_map(|s| match self.node(*s) {
                    Some(node) => self.floors.nodes[node].owner(),
                    None => self.in_the_way(*s),
                })
                .collect();
            objects.sort_unstable();
            objects.dedup();
            let wet = |s: &&Spot| match self.node(**s) {
                Some(node) => matches!(self.floors.nodes[node].state, State::Swim | State::Lava),
                None => !self.floors.has(**s) && matches!(self.cells[**s], Cell::Swim | Cell::Lava),
            };
            let mut water: Vec<String> = part
                .iter()
                .filter(wet)
                .filter_map(|s| {
                    let [x, y] = self.place(*s);
                    self.depth(x, y).map(|(_, source)| source.id.clone())
                })
                .collect();
            water.sort_unstable();
            water.dedup();
            let steepest = part
                .iter()
                .filter(|s| !wet(s) && self.node(**s).is_none() && !self.floors.has(**s))
                .filter_map(|s| {
                    let [x, y] = self.place(*s);
                    self.slope(x, y).map(|s| s.0)
                })
                .fold(0.0, f64::max);
            let built = |s: &Spot| self.node(*s).is_some() || self.floors.has(*s);
            let around = [path[start.saturating_sub(1)], path[end.min(path.len() - 1)]];
            out.push(Barrier {
                from: self.place(part[0]),
                to: self.place(part[part.len() - 1]),
                heights: part
                    .iter()
                    .any(built)
                    .then(|| around.map(|s| self.level(s))),
                steepest,
                objects,
                water,
            });
        }
        out
    }

    /// Drops every spot of a path that a straight line can skip. Keeps the
    /// ones where walking turns into swimming.
    fn straighten(&self, path: &[Spot]) -> Vec<Spot> {
        let mut out = vec![path[0]];
        let mut at = 0;
        while at + 1 < path.len() {
            let mut next = at + 1;
            // Doubling steps, then single ones, to keep long paths quick.
            let mut step = 1;
            while step > 0 {
                let try_to = next + step;
                if try_to < path.len() && self.clear_line(path[at], path[try_to]) {
                    next = try_to;
                    step *= 2;
                } else {
                    step /= 2;
                }
            }
            out.push(path[next]);
            at = next;
        }
        out
    }

    /// Whether the straight line between two spots is all walked or all swum.
    /// It follows the floor, so it can't end up on another one.
    fn clear_line(&self, a: Spot, b: Spot) -> bool {
        let swims = self.swims(a);
        let (from, to) = (self.place(a), self.place(b));
        let length = flat_distance(from, to);
        let mut spot = a;
        let mut gone = 0.0;
        while gone < length {
            let size = if self.node(spot).is_some() {
                COLUMN
            } else {
                CELL
            };
            gone = (gone + size / 4.0).min(length);
            let t = gone / length;
            let at = [0, 1].map(|i| from[i] + t * (to[i] - from[i]));
            if self.holds(spot, at) {
                continue;
            }
            let mut next = None;
            self.steps(spot, true, |s| {
                if self.holds(s, at) {
                    next = Some(s);
                }
            });
            match next {
                Some(s) if self.swims(s) == swims => spot = s,
                _ => return false,
            }
        }
        spot == b
    }

    /// Whether a point is in the cell or the column of a spot.
    fn holds(&self, spot: Spot, at: [f64; 2]) -> bool {
        let half = if self.node(spot).is_some() {
            COLUMN
        } else {
            CELL
        } / 2.0
            + 1e-9;
        let middle = self.place(spot);
        (0..2).all(|i| (at[i] - middle[i]).abs() <= half)
    }
}
