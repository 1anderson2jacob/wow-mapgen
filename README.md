# wow-mapgen

Generates World of Warcraft 3.3.5a maps from code, with the aim of letting an AI agent build complete maps over MCP.

A map is a spec: a JSON file in `maps/` that lists its hills, ridges, roads, rivers, lakes, ground textures, objects, buildings and forests. The MCP server lets an agent create and change specs, ask questions about the ground they make, and turn them into game files. The game files are always generated from the spec, never edited.

There are six maps so far, all made over MCP. All were tried in the 3.3.5a client on an AzerothCore server:

- `maps/MapgenTest.json`: a one-tile test map with a forest and a ridge.
- `maps/Volcano.json`: nine tiles, with a volcano in a swamp, wetlands around that, and forest around it all.
- `maps/MapgenHouses.json`: a one-tile test map with buildings.
- `maps/MapgenTrees.json`: a one-tile test map with furniture upstairs in an abbey, and huts on a giant tree.
- `maps/MapgenBridges.json`: a one-tile test map with six bridges over a river and a gorge.
- `maps/MapgenCellars.json`: a one-tile test map with an inn with a cellar, a mine, a den, a crypt and a half-buried wreck.

Minimap images aren't supported yet, and a map can have at most 16 tiles. [The roadmap](doc/roadmap.md) says what comes next.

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
| `add_features`, `change_feature`, `remove_features` | Edit what is on the map, down to a single tree |
| `list_revisions`, `compare`, `restore` | Show what changed and when, and go back |
| `inspect` | Height, slope, water, textures, nearby objects and walkability at given points |
| `find_route` | The way between two points, on foot or also swimming, or what blocks it |
| `view_map` | The map as text: heights, walkable regions, water, textures or objects |
| `find_assets` | Search the client for textures and the grass that grows on them, models, buildings and light. Explains its short words at the top |
| `build_map` | Generate the game files and check them |

Positions are world coordinates in yards, as `.gps` shows them in game: x grows north, y grows west. For `inspect` and `find_route`, `[x, y]` means ground level, and `[x, y, z]` the floor nearest height z.

Features apply in the order they are listed. Each has a permanent id, such as `hill-2`, that is never reused.

### Revisions

Every change to a map is kept as a revision. Each call that changes something carries a label, such as "add village", and calls in a row with the same label become one revision.

- `compare` shows what differs between two revisions, with the values: settings, and features added, removed, changed or put in another order.
- `restore` puts the map back to a revision and saves that as a new one, so it can be undone too. To undo the last change, restore the revision before it.
- If you edit a map's file yourself, or get another version of it from git, that becomes a revision the next time a tool opens the map.

The revisions are in `history/<map>/`, one file each with the whole spec. Git ignores that folder, so a fresh clone starts without history.

### Water

A `water` is a lake, ocean or lava. It fills the ground that is lower than its surface, so it needs a hollow: a hill or ridge with negative height. It can cover the whole map, an area, or a course.

A `river` makes its own bed, banks and water along a course, such as this one:

    {"kind": "river", "points": [[440, -360, 87], [170, -365, 64], [-110, -470, 37]], "width": 18}

- **Course:** each point has the height of the surface, which can only fall, or only rise, from the first to the last.
- **Size:** `width` is the water from side to side and `depth` the middle, 3 yards if left out. The depth can be a quarter of the width at most, so that swimmers can climb out.
- **Banks:** they rise to a yard above the water within 6 yards, and blend into the ground over `edge` yards, 20 if left out. Where the ground is too low, they hold the water in.
- **Mouth:** a river makes no banks in other water, so it opens into lakes, seas and other rivers. Add those first, end the course well inside them, and keep it at the height of their surface until it is outside of their outline. Where a river and a lake overlap, the lake's surface counts.
- **Cut off:** a warning says where dry ground cuts a river in two, or keeps it from water within 50 yards of its end. It also finds rivers made of levels and a `water`. A road needs a bridge, because a `level` across a river is a dam.

For both:

- The ocean is always at height 0, because the client has no other. A map with a coast needs its land above that.
- Players wade up to 1.5 yards deep and swim in deeper water. Routes may swim, unless told not to, and never cross lava.
- A chunk (33 yards) can't hold both water and lava.
- There is no deep sea that tires swimmers, so they can swim to the edge of the map.

Water that stops in the open, or drops like a wall, gets a warning.

### Forests

A `scatter` fills an area with trees, bushes or rocks at a given density. It keeps off steep slopes, roads, water, buildings, solid objects and what earlier scatters place.

Many rocks are open on a side, because they are made to be set into a cliff. The client draws rock from outside only, so players see straight through them there. `find_assets` marks such models as `open`, with the side and how much of it shows. If it shows on the map, a warning says so. The tool draws the model from all around to find out, with the ground around it. What other models or buildings hide isn't counted.

Each thing in it has its own id, such as `scatter-10/8849.8409`, which `inspect` shows. Changing or removing one leaves all the others where they are. So does changing the density, the area or a road: that only adds or removes things.

The game hides things under a yard in size when the camera is more than 30 yards away. So those of 0.9 yards and up, such as a common barrel, are made just larger than a yard. `find_assets` says which are smaller than that and will vanish.

### Buildings

A `building` places a whole WMO: a house, tower, castle or ruin. `find_assets` with kind `building` lists all 1,985, with their size and furniture sets.

- **Height:** a building's origin can be at its floor, under its foundation or halfway up. So each one stands as far above the ground as Blizzard usually has it, from the table in `src/buildings.tsv`, and `raise` counts from there. If the ground would show on the floor of a room, the building is lifted by up to 0.3 yards. `find_assets` says when that height is uncertain, or a guess because no stock map uses the building.
- **Ground:** a building needs level ground, so put a `level` under it. If one side hangs in the air or the ground comes through the floor, a warning says which `level` would fit. Some buildings need higher ground in places, such as a tree whose trunks stand at different heights. The tool sees that from walls that are open at the bottom, and a warning says where.
- **Furniture:** what is always there, plus one of the building's furniture sets if you name it.
- **Leaning:** `lean_front` and `lean_right`, for ruins and wrecks. Buildings can't be scaled.
- **Indoors:** routes lead through doorways and up stairs. `inspect` lists every floor at a point, `view_map` can show one level, and a map's summary says how much of each building players can reach. Steps up to 0.9 yards count as walkable.
- **Things on floors:** an object or another building can stand on a building instead of on the ground, such as a barrel upstairs or a hut in a giant tree. `on` is the id of that building, and `height` picks the floor: the one nearest that many yards above the building's origin. `inspect` shows the number for each floor. A building stands as high above a floor as it would above the ground.
  - What stands on a building moves and turns with it, in the same revision.
  - A building can only be removed together with what stands on it.
  - If there is no floor within 2 yards of that height, the thing hangs in the air and a warning says so. That happens when a building is moved in the file itself, because its things then stay behind.
  - The game doesn't show models of the map in a building's indoor rooms, which most large buildings have. So `build_map` writes a copy of the building with those things as its own furniture, and places that instead. The copies are in `World/wmo/mapgen` in the patch. One is as large as the original: 1.1 MB for the abbey.
  - A building can't stand in an indoor room of another. A warning says so.
- **Objects in walls:** a warning says when an object stands more than half a yard in a building's wall, or by more than 30% of its size. If moving it straight out is enough, it says to where. Things inside other furniture get no warning, because Blizzard often places chairs and crates like that.

### Cellars, mines and caves

The ground opens by itself where it keeps players out of a building's rooms: over the stairs to a cellar, or where a hill crosses the mouth of a mine. A map's summary says how many holes lead into each building.

- **Where:** the tool takes the ground out of every open room of the model and looks which rooms players could then walk into. The squares where the ground was in their way are opened.
- **Gaps:** the game can only leave out squares of 8.33 yards, on a fixed grid. If one would stick out beyond the building, players would fall out of the world there or see the void, and it could leave a pit in a hillside. Such a square stays shut, and so do the building's others if its rooms can't be entered properly without it. A warning then names the nearest position where it fits, if there is one within about 4 yards along each axis. Most cellars fit best if they face north, south, east or west.
- **Filled:** `"filled": true` keeps a building full of earth. That is for ruins and wrecks that are half buried, which Blizzard leaves like that too.
- **Hills:** a cave or mine has to be covered by a hill, because from above players see through its ceilings. Nothing makes that hill unasked. `find_assets` says where the mouth is, how much higher or lower the ground there has to be than at the origin, and how far behind the mouth the hill can start. A mountainside works best, as on Blizzard's maps: a `level` that is flat up to there and then rises steadily, by about a yard per yard, until it is well above the ceilings. If the mouth is buried, a ceiling sticks out or the rock ends in the air, a warning says where and by how much.
- **Pits:** a pit that players can only jump into, such as `prisonoubliette.wmo`, stays shut, because routes don't drop down.

### Bridges

A bridge is a building too, but its origin says little about where it goes. So give it `between`, a point `[x, y]` on each bank, instead of `at` and `facing`:

    {"kind": "building", "model": "world/wmo/.../elwynnwidebridge.wmo", "between": [[-137, 330], [-163, 330]]}

- **Place:** the ends of its deck stand on the ground at those points, or up to 0.3 yards above it, so that no ground shows between the first planks. If one bank is higher, it is tilted by up to 5 degrees. If that isn't enough, a warning says which `level` would raise or lower a bank. Nothing changes the ground unasked. `raise` counts from there.
- **Length:** bridges can't be stretched. `find_assets` says how long each one is. If the points are more than 4 yards farther apart or closer than that, the bridge goes in the middle between them, and a warning lists some that fit better.
- **Piers:** many bridges stand on piers, which only reach so far down. `find_assets` says how far below its ends the ground may be. If piers hang in the air, a warning says how high the ground under them has to be. Rope bridges and most small ones have none.
- **Crossing:** a map's summary says whether players can walk across each bridge. `find_route` also leads under it, on foot or swimming.
- **Things on it:** as on any building, with `on` and `height`. They move, turn and tilt with it. `height` counts as if the bridge weren't tilted, as `inspect` shows it.
- The tool finds the deck in the model, by following the walkway from its middle to both ends. `src/bridges.tsv` holds the lengths of all 98 bridges, and how far their piers reach.

This makes the tables of buildings and bridges again, in about a minute. It also places every building of Blizzard's maps again and reports how many boxes and chunk lists come out the same:

```bash
target/release/wow-mapgen survey-buildings "<client folder>" src/buildings.tsv src/bridges.tsv
```

### Textures

The client keeps the shine of a ground texture in a second file, ending in `_s.blp`. Without it, the ground shows as bright green, so such textures are refused and `find_assets` leaves them out.

### Grass

The client grows grass by itself, depending on the ground texture. Each texture gets the kind that Blizzard's own maps use most with it, listed in `src/grass.tsv`. This makes the list again, in about a minute:

```bash
target/release/wow-mapgen survey "<client folder>" src/grass.tsv
```

No grass grows where a building's floor is near the ground, because it would show inside. The game can only turn grass off in squares of about 4 yards, so a strip of up to that width beside the walls is bare too.

## Build

`build_map`, or this command, writes a map to `out/<map>` and runs both checkers on it:

```bash
target/release/wow-mapgen build "<client folder>" . MapgenTest
```

Each build replaces that whole folder. The client patch is `patch-4.MPQ` in there, which belongs in the client's `Data` folder. Older builds had a `patch-enUS-4.MPQ` for `Data/enUS` instead: remove that one. A patch holds one map, so installing another one replaces it.

The rest of the folder holds the same files unpacked, laid out as a Noggit project folder. Noggit has to load it from a Windows drive, because it mixes upper and lower case in file names and WSL paths are case-sensitive.

## Check

`tools/check.py` and `tools/check_mpq.py` read the raw bytes and share no code with the generator. `check.py` also accepts Blizzard's own maps, which is how to confirm that a new check is right:

```bash
target/release/wow-mapgen extract "<client folder>" stock 'World\Maps\Azeroth\Azeroth.wdt' 'World\Maps\Azeroth\Azeroth.wdl' 'World\Maps\Azeroth\Azeroth_32_48.adt'
python3 tools/check.py stock Azeroth
```

Two tests go with them. The first plants faults in a built map and makes sure `check.py` finds each one. The second makes a hilly, wooded map with water and buildings over MCP, compares the server's answers with the files, and undoes changes:

```bash
python3 tools/test_check.py out/MapgenTest
python3 tools/test_server.py target/release/wow-mapgen "<client folder>"
```

`MapgenTest` has no water or buildings, so to plant faults in those as well, let the second test keep its map:

```bash
python3 tools/test_server.py target/release/wow-mapgen "<client folder>" /tmp/servertest
python3 tools/test_check.py /tmp/servertest/out/ServerTest
```

Slopes up to 50° count as walkable. In the client, a player walking up the test ridge stopped where the ground goes from 43–45° to 53°, which fits that limit. AzerothCore's `mmaps_generator` allows up to 60°, so creatures may cross slopes that players can't.
