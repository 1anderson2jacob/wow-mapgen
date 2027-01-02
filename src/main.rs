mod adt;
mod bridge;
mod building;
mod client;
mod dbc;
mod feet;
mod grass;
mod ground;
mod history;
mod model;
mod project;
mod refit;
mod scatter;
mod server;
mod shell;
mod spec;
mod terrain;
mod walls;
mod water;
mod wdl;
mod wdt;

use anyhow::{Result, bail, ensure};
use project::Project;
use std::path::Path;

const USAGE: &str = "usage:
  wow-mapgen mcp <client folder> <project folder>
  wow-mapgen build <client folder> <project folder> <map>
  wow-mapgen extract <client folder> <output folder> <file in client>...
  wow-mapgen survey <client folder> <file for the grass table>
  wow-mapgen survey-buildings <client folder> <file for the table of buildings> <file for the table of bridges>";

/// Makes the C library hand large blocks back to the system as soon as they are
/// free. Rooms of large buildings take more than a gigabyte to work out, and a
/// server that runs for hours would keep that.
fn give_back_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn mallopt(setting: i32, value: i32) -> i32;
        }
        const MMAP_THRESHOLD: i32 = -3;
        // SAFETY: it takes no pointers, and no other thread runs yet.
        unsafe { mallopt(MMAP_THRESHOLD, 256 * 1024) };
    }
}

fn main() -> Result<()> {
    give_back_memory();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["mcp", client, root] => server::serve(Path::new(client), Path::new(root)),
        ["build", client, root, map] => {
            let (report, passed) = Project::open(Path::new(client), Path::new(root))?.build(map)?;
            print!("{report}");
            ensure!(passed, "the checks failed");
            Ok(())
        }
        ["extract", client, out, files @ ..] if !files.is_empty() => {
            Project::extract(Path::new(client), Path::new(out), files)
        }
        ["survey", client, table] => {
            let (text, per_tile, per_chunk) = grass::survey(Path::new(client))?;
            std::fs::write(table, text)?;
            println!("Most models in one tile: {per_tile}, in one chunk: {per_chunk}");
            Ok(())
        }
        ["survey-buildings", client, table, bridges] => {
            let survey = building::survey(Path::new(client))?;
            std::fs::write(table, survey.heights)?;
            std::fs::write(bridges, survey.bridges)?;
            let report = survey.report;
            print!("{report}");
            Ok(())
        }
        _ => bail!(USAGE),
    }
}
