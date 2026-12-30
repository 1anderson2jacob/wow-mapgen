# wow-mapgen

Generates World of Warcraft 3.3.5a maps from code, with the aim of letting an AI agent build complete maps over MCP.

A map is a spec: a JSON file in `maps/` that lists its hills, ridges, roads, ground textures and objects. The MCP server lets an agent create and change specs, ask questions about the ground they make, and turn them into game files. The game files are always generated from the spec, never edited.

`maps/MapgenTest.json` is a one-tile test map. It was made over MCP and works in the 3.3.5a client on an AzerothCore server. Buildings (WMOs), water and minimap images aren't supported yet, and a map can have at most 16 tiles. [The roadmap](doc/roadmap.md) says what comes next.

## Set up

You need Rust, Python 3 and a stock 3.3.5a client (enUS). The client is only read, never changed.

```bash
cargo build --release
```

To use the server from Claude Code, put this in `.mcp.json` in this folder, with your own full paths, and start a session here:

```json
{
  "mcpServers": {
    "wow-mapgen": {
      "command": "<this folder>/target/release/wow-mapgen",
      "args": ["mcp", "<client folder>", "<this folder>"]
    }
  }
}
```

## Tools

| Tool | What it does |
|---|---|
| `list_maps`, `get_map` | Show the maps, or one map's spec with a summary of its ground |
| `create_map`, `change_map` | Start a map, or change its settings: tiles, base texture, light and so on |
| `add_features`, `change_feature`, `remove_features` | Edit what is on the map |
| `inspect` | Height, slope, textures, nearby objects and walkability at given points |
| `find_route` | The way on foot between two points, or what blocks it |
| `view_map` | The map as text: heights, walkable regions or textures |
| `find_assets` | Search the client for textures, models and light |
| `build_map` | Generate the game files and check them |

Positions are world coordinates in yards, as `.gps` shows them in game: x grows north, y grows west.

Features apply in the order they are listed. Each has a permanent id, such as `hill-2`, that is never reused.

## Build

`build_map`, or this command, writes a map to `out/<map>` and runs both checkers on it:

```bash
target/release/wow-mapgen build "<client folder>" . MapgenTest
```

Each build replaces that whole folder. The client patch is `patch-enUS-4.MPQ` in there, which belongs in the client's `Data/enUS` folder. A patch holds one map, so installing another one replaces it.

The rest of the folder holds the same files unpacked, laid out as a Noggit project folder. Noggit has to load it from a Windows drive, because it mixes upper and lower case in file names and WSL paths are case-sensitive.

## Check

`tools/check.py` and `tools/check_mpq.py` read the raw bytes and share no code with the generator. `check.py` also accepts Blizzard's own maps, which is how to confirm that a new check is right:

```bash
target/release/wow-mapgen extract "<client folder>" stock 'World\Maps\Azeroth\Azeroth.wdt' 'World\Maps\Azeroth\Azeroth.wdl' 'World\Maps\Azeroth\Azeroth_32_48.adt'
python3 tools/check.py stock Azeroth
```

Slopes up to 50° count as walkable. In the client, a player walking up the test ridge stopped where the ground goes from 43–45° to 53°, which fits that limit. AzerothCore's `mmaps_generator` allows up to 60°, so creatures may cross slopes that players can't.
