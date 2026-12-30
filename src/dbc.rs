//! Adds rows to the client's DBC tables (3.3.5a layouts, four-byte columns).

use anyhow::{Context, Result, ensure};

const HEADER: usize = 20;
const LOCALES: usize = 16;

struct Dbc {
    columns: usize,
    rows: Vec<Vec<u32>>,
    strings: Vec<u8>,
}

impl Dbc {
    fn parse(data: &[u8], columns: usize) -> Result<Self> {
        ensure!(
            data.len() >= HEADER && &data[..4] == b"WDBC",
            "not a DBC file"
        );
        let words = |d: &[u8]| -> Vec<u32> {
            d.as_chunks()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect()
        };
        let head = words(&data[4..HEADER]);
        let (rows, row_size) = (head[0] as usize, head[2] as usize);
        ensure!(
            head[1] as usize == columns && row_size == columns * 4,
            "unexpected layout: {} columns, {row_size} bytes per row",
            head[1]
        );
        let strings_at = HEADER + rows * row_size;
        ensure!(
            data.len() == strings_at + head[3] as usize,
            "file size doesn't match its header"
        );
        Ok(Self {
            columns,
            rows: data[HEADER..strings_at]
                .chunks_exact(row_size)
                .map(words)
                .collect(),
            strings: data[strings_at..].to_vec(),
        })
    }

    fn add_string(&mut self, s: &str) -> u32 {
        let offset = self.strings.len() as u32;
        self.strings.extend_from_slice(s.as_bytes());
        self.strings.push(0);
        offset
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = b"WDBC".to_vec();
        let head = [
            self.rows.len(),
            self.columns,
            self.columns * 4,
            self.strings.len(),
        ];
        for v in head
            .iter()
            .map(|v| *v as u32)
            .chain(self.rows.iter().flatten().copied())
        {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.strings);
        out
    }
}

/// Adds a new open-world map to `Map.dbc`.
///
/// The row starts as a copy of map 0 (Eastern Kingdoms), so every column not
/// set here holds a value the client already accepts.
pub fn add_map(map_dbc: &[u8], id: u32, directory: &str, name: &str) -> Result<Vec<u8>> {
    let mut dbc = Dbc::parse(map_dbc, 66).context("Map.dbc")?;
    ensure!(
        dbc.rows.iter().all(|r| r[0] != id),
        "map id {id} is already used"
    );
    let template = dbc.rows.iter().find(|r| r[0] == 0);
    let mut row = template.context("Map.dbc has no map 0 to copy")?.clone();
    row[0] = id;
    row[1] = dbc.add_string(directory);
    let name = dbc.add_string(name);
    row[5..5 + LOCALES].fill(name);
    dbc.rows.push(row);
    Ok(dbc.to_bytes())
}

/// Gives a map the sky, fog and sunlight colours of Eastern Kingdoms by adding
/// a map-wide row to `Light.dbc`. Blizzard's zone maps all have one.
pub fn add_light(light_dbc: &[u8], map: u32) -> Result<Vec<u8>> {
    let mut dbc = Dbc::parse(light_dbc, 15).context("Light.dbc")?;
    ensure!(
        dbc.rows.iter().all(|r| r[1] != map),
        "map {map} already has lights"
    );
    // Columns are id, map, then a position. Position 0,0,0 covers the whole map.
    let template = dbc.rows.iter().find(|r| r[1..5] == [0; 4]);
    let mut row = template
        .context("Light.dbc has no map-wide light for map 0")?
        .clone();
    row[0] = 1 + dbc.rows.iter().map(|r| r[0]).max().unwrap_or(0);
    row[1] = map;
    dbc.rows.push(row);
    Ok(dbc.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: Vec<Vec<u32>>) -> Vec<u8> {
        Dbc {
            columns: rows[0].len(),
            rows,
            strings: vec![0],
        }
        .to_bytes()
    }

    #[test]
    fn map_row_copies_map_zero_and_gets_its_own_names() {
        let mut zero = vec![0; 66];
        zero[57] = 7;
        let dbc = Dbc::parse(
            &add_map(&table(vec![zero]), 900, "Dir", "Shown").unwrap(),
            66,
        )
        .unwrap();
        let row = &dbc.rows[1];
        assert_eq!((dbc.rows.len(), row[0], row[57]), (2, 900, 7));
        assert!(dbc.strings[row[1] as usize..].starts_with(b"Dir\0"));
        assert!(dbc.strings[row[5] as usize..].starts_with(b"Shown\0"));
    }

    #[test]
    fn used_map_id_is_rejected() {
        assert!(add_map(&table(vec![vec![0; 66]]), 0, "Dir", "Shown").is_err());
    }

    #[test]
    fn light_row_copies_the_map_wide_light() {
        let mut local = vec![0; 15];
        (local[0], local[2], local[7]) = (40, 1, 5);
        let mut wide = vec![0; 15];
        (wide[0], wide[7]) = (1, 12);
        let out = add_light(&table(vec![local, wide]), 900).unwrap();
        let row = &Dbc::parse(&out, 15).unwrap().rows[2];
        assert_eq!((row[0], row[1], row[2], row[7]), (41, 900, 0, 12));
    }
}
