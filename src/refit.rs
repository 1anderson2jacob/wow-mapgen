//! Writes a copy of a building with more furniture in it.
//!
//! The game doesn't show models of the map that stand in an indoor room, only
//! the building's own furniture. So what is put there goes into a copy of the
//! building, which has the same walls.
//!
//! The new pieces go into the basic furniture set, which is always there. If
//! another set was chosen, they go into a new one with the same furniture. A new
//! one every time would be simpler, but AzerothCore only knows the set that a
//! placement names, so creatures would walk through the basic furniture.

use crate::model::Point;
use anyhow::{Context, Result, ensure};

/// Something to add to a building, in the building's own axes.
pub struct Piece<'a> {
    pub model: &'a str,
    pub at: Point,
    /// Its rotation as a quaternion, x, y, z, w.
    pub turn: [f64; 4],
    pub scale: f64,
    /// The number of the group that it stands in.
    pub room: u32,
}

/// The files of a building as they are in the client.
#[derive(Clone, Debug, PartialEq)]
pub struct Files {
    pub root: Vec<u8>,
    pub groups: Vec<Vec<u8>>,
}

/// Bytes of one furniture set, and of one piece of furniture.
const SET: usize = 32;
const PIECE: usize = 40;
/// Where in the header the counts of names, pieces and sets are.
const NAMES: usize = 16;
const PIECES: usize = 20;
const SETS: usize = 24;
/// The header of a group comes before its other parts.
const GROUP_HEADER: usize = 68;
const GROUP_FLAGS: usize = 8;
/// Marks a group that lists furniture.
const FURNISHED: u32 = 0x800;
/// The colour of light on a piece if the building has no other: blue, green,
/// red, and what stock files always have after them.
const LIGHT: [u8; 4] = [127, 127, 127, 255];
pub const SET_NAME: &str = "Set_Mapgen";

/// The parts of a file, by their name as it is stored.
struct Parts(Vec<([u8; 4], Vec<u8>)>);

impl Parts {
    fn read(mut data: &[u8]) -> Result<Self> {
        let mut all = vec![];
        while !data.is_empty() {
            let (name, rest) = data.split_first_chunk::<4>().context("cut short")?;
            let (size, rest) = rest.split_first_chunk::<4>().context("cut short")?;
            let size = u32::from_le_bytes(*size) as usize;
            ensure!(size <= rest.len(), "a part runs past the end of the file");
            let (part, rest) = rest.split_at(size);
            all.push((*name, part.to_vec()));
            data = rest;
        }
        Ok(Self(all))
    }

    fn write(&self) -> Vec<u8> {
        let mut out = vec![];
        for (name, part) in &self.0 {
            out.extend(name);
            out.extend((part.len() as u32).to_le_bytes());
            out.extend(part);
        }
        out
    }

    /// `name` is as in the documentation, so the wrong way round.
    fn get(&mut self, name: &str) -> Result<&mut Vec<u8>> {
        let found = self.0.iter_mut().find(|(n, _)| is(n, name));
        found
            .map(|(_, part)| part)
            .with_context(|| format!("the building has no {name}"))
    }
}

fn is(stored: &[u8; 4], name: &str) -> bool {
    stored.iter().rev().eq(name.as_bytes())
}

fn number(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at + 4).context("cut short")?;
    Ok(u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
}

fn add_to(data: &mut [u8], at: usize, more: u32) -> Result<()> {
    let new = number(data, at)? + more;
    data[at..at + 4].copy_from_slice(&new.to_le_bytes());
    Ok(())
}

/// Adds furniture to a building whose placement names the furniture set `set`.
/// Returns its files and the number of the set to name instead.
pub fn refit(files: &Files, set: usize, pieces: &[Piece]) -> Result<(Files, u16)> {
    let mut root = Parts::read(&files.root)?;
    let mut groups = files
        .groups
        .iter()
        .map(|g| Group::read(g))
        .collect::<Result<Vec<_>>>()?;

    let old = root.get("MODD")?.clone();
    let first = old.len() / PIECE;
    let sets = root.get("MODS")?;
    let count = sets.len() / SET;
    // A set is one stretch of pieces, so what it had is repeated at the end, for
    // the new ones to follow.
    let start = number(sets, set * SET + 20)? as usize;
    let size = number(sets, set * SET + 24)? as usize;
    let these = old.get(start * PIECE..(start + size) * PIECE);
    let mut new = these.context("a furniture set runs past the end")?.to_vec();
    for group in &mut groups {
        let again: Vec<usize> = group
            .furniture
            .iter()
            .map(|i| usize::from(*i))
            .filter(|i| (start..start + size).contains(i))
            .map(|i| first + i - start)
            .collect();
        for i in again {
            group.add(i)?;
        }
    }

    let mut names: Vec<(&str, u32)> = vec![];
    for piece in pieces {
        let name = match names.iter().find(|(model, _)| *model == piece.model) {
            Some((_, at)) => *at,
            None => {
                let part = root.get("MODN")?;
                let at = part.len() as u32;
                // Stock files name models like this, and mean the .m2 file.
                let stem = piece.model.strip_suffix(".m2").unwrap_or(piece.model);
                part.extend(stem.to_uppercase().replace('/', "\\").bytes());
                part.extend(b".MDX\0");
                names.push((piece.model, at));
                at
            }
        };
        // The upper byte of this number has flags, which stock pieces don't use.
        ensure!(name < 1 << 24, "the building has too many models");
        let room = groups
            .get_mut(piece.room as usize)
            .context("the building has no such room")?;
        let light = light(&old, &room.furniture, piece.at);
        room.add(first + new.len() / PIECE)?;
        new.extend(name.to_le_bytes());
        let numbers = piece.at.iter().chain(&piece.turn).chain([&piece.scale]);
        for v in numbers {
            new.extend((*v as f32).to_le_bytes());
        }
        new.extend(light);
    }

    let size = new.len() / PIECE;
    root.get("MODD")?.extend(new);
    let range = [first as u32, size as u32].map(u32::to_le_bytes).concat();
    let sets = root.get("MODS")?;
    if set == 0 {
        sets[20..28].copy_from_slice(&range);
    } else {
        let mut entry = [0; SET];
        entry[..SET_NAME.len()].copy_from_slice(SET_NAME.as_bytes());
        entry[20..28].copy_from_slice(&range);
        sets.extend(entry);
    }
    let header = root.get("MOHD")?;
    add_to(header, NAMES, names.len() as u32)?;
    // Some stock files count more pieces here than they have.
    let all = (first + size) as u32;
    header[PIECES..PIECES + 4].copy_from_slice(&all.to_le_bytes());
    add_to(header, SETS, u32::from(set > 0))?;
    let files = Files {
        root: root.write(),
        groups: groups.iter().map(Group::write).collect(),
    };
    Ok((files, if set == 0 { 0 } else { count as u16 }))
}

/// The light on the nearest piece of furniture: in the same room if there is
/// any. Blizzard's pieces mostly have about the same as the one beside them.
fn light(pieces: &[u8], room: &[u16], at: Point) -> [u8; 4] {
    let nearest = |some: &mut dyn Iterator<Item = &[u8]>| {
        let distance = |piece: &&[u8]| -> f64 {
            let along = |i: usize| {
                let bytes = piece[4 + 4 * i..8 + 4 * i].try_into().expect("4 bytes");
                f64::from(f32::from_le_bytes(bytes)) - at[i]
            };
            (0..3).map(|i| along(i).powi(2)).sum()
        };
        some.min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .map(|piece| piece[36..40].try_into().expect("4 bytes"))
    };
    let all: Vec<&[u8]> = pieces.chunks(PIECE).collect();
    nearest(
        &mut room
            .iter()
            .filter_map(|i| all.get(usize::from(*i)).copied()),
    )
    .or_else(|| nearest(&mut all.iter().copied()))
    .unwrap_or(LIGHT)
}

/// One group's file.
struct Group {
    /// The version, and what comes after the group.
    before: Vec<u8>,
    after: Vec<u8>,
    header: Vec<u8>,
    parts: Parts,
    /// The furniture it lists.
    furniture: Vec<u16>,
}

impl Group {
    fn read(data: &[u8]) -> Result<Self> {
        let mut file = Parts::read(data)?;
        let at = file.0.iter().position(|(n, _)| is(n, "MOGP"));
        let at = at.context("a group's file has no group")?;
        let after = Parts(file.0.split_off(at + 1)).write();
        let (_, group) = file.0.pop().expect("it was just found");
        ensure!(group.len() >= GROUP_HEADER, "a group is cut short");
        let (header, parts) = group.split_at(GROUP_HEADER);
        let mut parts = Parts::read(parts)?;
        let furniture = match parts.get("MODR") {
            Ok(list) => list.as_chunks::<2>().0.to_vec(),
            Err(_) => vec![],
        };
        Ok(Self {
            before: file.write(),
            after,
            header: header.to_vec(),
            parts,
            furniture: furniture.into_iter().map(u16::from_le_bytes).collect(),
        })
    }

    fn add(&mut self, piece: usize) -> Result<()> {
        let piece = u16::try_from(piece).context("the building has too much furniture")?;
        self.furniture.push(piece);
        Ok(())
    }

    fn write(&self) -> Vec<u8> {
        let mut header = self.header.clone();
        let mut parts = Parts(self.parts.0.clone());
        if !self.furniture.is_empty() {
            let list: Vec<u8> = self
                .furniture
                .iter()
                .flat_map(|i| i.to_le_bytes())
                .collect();
            match parts.get("MODR") {
                Ok(old) => *old = list,
                Err(_) => {
                    // After the batches and lights, as in stock files.
                    let last = parts
                        .0
                        .iter()
                        .rposition(|(n, _)| is(n, "MOBA") || is(n, "MOLR"));
                    let at = last.map_or(parts.0.len(), |i| i + 1);
                    parts.0.insert(at, (*b"RDOM", list));
                }
            }
            header[GROUP_FLAGS + 1] |= (FURNISHED >> 8) as u8;
        }
        header.extend(parts.write());
        let mut out = self.before.clone();
        out.extend(Parts(vec![(*b"PGOM", header)]).write());
        out.extend(&self.after);
        out
    }
}

/// The client finds the minimap of a building's rooms by the building's name,
/// in this file. Returns it with the same pictures for some copies, given as
/// the paths of the building and its copy. None if there are none.
pub fn minimaps(list: &[u8], copies: &[(&str, &str)]) -> Option<Vec<u8>> {
    // As in the file: without the first folder and the ending.
    let name = |path: &str| {
        let path = path.strip_prefix("world/").unwrap_or(path);
        path.strip_suffix(".wmo").unwrap_or(path).replace('/', "\\")
    };
    let text = String::from_utf8_lossy(list);
    let mut lines = String::new();
    for (from, to) in copies {
        let (from, to) = (name(from), name(to));
        for line in text.lines() {
            let rest = line
                .get(..from.len())
                .filter(|start| start.eq_ignore_ascii_case(&from))
                .and_then(|_| line.get(from.len()..));
            // Not another building whose name only starts the same.
            let room = |rest: &&str| {
                let b = rest.as_bytes();
                b.len() > 4
                    && b[0] == b'_'
                    && b[1..4].iter().all(u8::is_ascii_digit)
                    && b[4] == b'_'
            };
            if let Some(rest) = rest.filter(room) {
                lines += &format!("{to}{rest}\r\n");
            }
        }
    }
    let folder = copies.first().map(|(_, to)| name(to))?;
    let folder = folder.rsplit_once('\\').map_or("", |(folder, _)| folder);
    (!lines.is_empty()).then(|| {
        let mut out = list.to_vec();
        if !out.ends_with(b"\n") {
            out.extend(b"\r\n");
        }
        out.extend(format!("dir: {folder}\r\n{lines}").bytes());
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, data: &[u8]) -> Vec<u8> {
        let mut stored: [u8; 4] = name.as_bytes().try_into().unwrap();
        stored.reverse();
        Parts(vec![(stored, data.to_vec())]).write()
    }

    fn piece(at: f32, light: u8) -> Vec<u8> {
        let mut out = vec![0; 4];
        for v in [at, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0] {
            out.extend(v.to_le_bytes());
        }
        out.extend([light, 0, 0, 255]);
        out
    }

    /// Two rooms, the first with three pieces, of which the last two are a set.
    fn house() -> Files {
        let mut header = vec![0; 64];
        for (at, n) in [(4, 2), (NAMES, 1), (PIECES, 9), (SETS, 2)] {
            header[at] = n;
        }
        let (mut basic, mut chosen) = ([0; SET], [0; SET]);
        (basic[24], chosen[20], chosen[24]) = (1, 1, 2);
        let pieces = [piece(0.0, 10), piece(5.0, 20), piece(9.0, 30)].concat();
        let root = [
            part("MVER", &[17, 0, 0, 0]),
            part("MOHD", &header),
            part("MODS", &[basic, chosen].concat()),
            part("MODN", b"CHAIR.MDX\0"),
            part("MODD", &pieces),
            part("MFOG", &[7; 48]),
        ];
        let group = |furnished: bool, parts: &[Vec<u8>]| {
            let mut header = vec![0; GROUP_HEADER];
            header[GROUP_FLAGS + 1] = if furnished { 8 } else { 0 };
            let inside = [header, parts.concat()].concat();
            [part("MVER", &[17, 0, 0, 0]), part("MOGP", &inside)].concat()
        };
        let list = part("MODR", &[0, 0, 1, 0, 2, 0]);
        let (faces, tree) = (part("MOBA", &[1; 24]), part("MOBN", &[2; 16]));
        Files {
            root: root.concat(),
            groups: vec![
                group(true, &[faces.clone(), list, tree.clone()]),
                group(false, &[faces, tree]),
            ],
        }
    }

    fn add(set: usize, room: u32) -> (Files, u16) {
        let barrel = Piece {
            model: "world/barrel.m2",
            at: [8.0, 1.0, 2.0],
            turn: [0.0, 0.0, 0.0, 1.0],
            scale: 2.0,
            room,
        };
        refit(&house(), set, &[barrel]).unwrap()
    }

    #[test]
    fn a_copy_has_the_chosen_set_and_the_new_pieces() {
        let (files, set) = add(1, 0);
        assert_eq!(set, 2);
        let mut root = Parts::read(&files.root).unwrap();
        let entry = root.get("MODS").unwrap()[2 * SET..].to_vec();
        assert!(entry.starts_with(SET_NAME.as_bytes()));
        assert_eq!((entry[20], entry[24]), (3, 3));
        assert_eq!(root.get("MODN").unwrap(), b"CHAIR.MDX\0WORLD\\BARREL.MDX\0");
        let pieces = root.get("MODD").unwrap().clone();
        let old = Parts::read(&house().root)
            .unwrap()
            .get("MODD")
            .unwrap()
            .clone();
        assert_eq!(pieces[..3 * PIECE], old);
        assert_eq!(pieces[3 * PIECE..5 * PIECE], old[PIECE..]);
        // The new one names the second model, and has the light of the nearest.
        assert_eq!((pieces[5 * PIECE], pieces[6 * PIECE - 4]), (10, 30));
        let header = root.get("MOHD").unwrap();
        assert_eq!((header[NAMES], header[PIECES], header[SETS]), (2, 6, 3));
        let group = Group::read(&files.groups[0]).unwrap();
        assert_eq!(group.furniture, [0, 1, 2, 3, 4, 5]);
        // What isn't touched stays the same.
        assert_eq!(files.groups[1], house().groups[1]);
    }

    #[test]
    fn a_bare_room_gets_a_list() {
        let (files, set) = add(0, 1);
        let mut root = Parts::read(&files.root).unwrap();
        // The basic set is now its one piece again, and the new one.
        let sets = root.get("MODS").unwrap();
        assert_eq!((set, sets.len(), sets[20], sets[24]), (0, 2 * SET, 3, 2));
        assert_eq!(root.get("MOHD").unwrap()[SETS], 2);
        let group = Group::read(&files.groups[1]).unwrap();
        assert_eq!(group.furniture, [4]);
        let order: Vec<[u8; 4]> = group.parts.0.iter().map(|p| p.0).collect();
        assert_eq!(order, [*b"ABOM", *b"RDOM", *b"NBOM"]);
        assert_eq!(number(&group.header, GROUP_FLAGS).unwrap(), FURNISHED);
        let other = Group::read(&files.groups[0]).unwrap();
        assert_eq!(other.furniture, [0, 1, 2, 3]);
    }

    #[test]
    fn a_copy_has_the_same_minimap() {
        let list = b"dir: WMO\\A\r\nWMO\\A\\Inn_000_00_00.blp\t1.blp\r\nWMO\\A\\Inn_Big_000_00_00.blp\t2.blp\r\n";
        let copy = ("world/wmo/a/inn.wmo", "world/wmo/mapgen/x.wmo");
        let new = String::from_utf8(minimaps(list, &[copy]).unwrap()).unwrap();
        let added = &new[list.len()..];
        assert_eq!(
            added,
            "dir: wmo\\mapgen\r\nwmo\\mapgen\\x_000_00_00.blp\t1.blp\r\n"
        );
        assert!(minimaps(list, &[("world/wmo/a/hut.wmo", copy.1)]).is_none());
        assert!(minimaps(list, &[]).is_none());
    }
}
