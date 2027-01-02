# wow-mapgen — Roadmap

Jan 1, 2027 · updated after the first zone, Diamond Hollow. **[impl]** marks what is built. The [README](../README.md) covers how to use it.

## Overview

An AI agent (Claude, over MCP) generates complete WoW 3.3.5a maps with no human intervention. Milestone 1 proved the whole path on one tile: an agent made it over MCP, and it works in the real client. Milestone 2 is a small zone built from a short description.

**Requirements** (the user's)

- The agent understands what it has built without depending on screenshots. If that needs new tooling, we build it.
- The agent never has to operate a mouse.
- Eventually, an app to view maps, select parts and tell the agent what to change about the selection, or about the whole map.
- Review is optional, never a blocking step.

**Decisions so far**

- Write the map files directly instead of automating Noggit, whose scripts are brushes driven by the mouse. **[impl]**
- Language: Rust, on `warcraft-rs` pinned to one commit. **[impl]**
- The spec is the source of truth. Game files are always generated from it, never edited. **[impl]**
- Changes are grouped into revisions by label: each call names the change it is part of, and calls in a row with the same label are one revision (the user, 29 Dec 2026). **[impl]**
- The history stays out of git, so a fresh clone starts without one (the user, 29 Dec 2026). **[impl]**
- Server core: AzerothCore.
- Lighting is chosen per map, when making a real map (the user, 29 Dec 2026). Until then maps copy Eastern Kingdoms' light.
- Buildings come in three steps, 2d to 2f, and the goal is to place any building, not a chosen few (the user, 29 Dec 2026).
- Points can have a height: `[x, y]` is ground level, `[x, y, z]` the floor nearest `z`. Things on a building name it in `on` and the floor by `height` above its origin, and move with it (the user, 30 Dec 2026). **[impl]**
- 2e is built in this order: grass, walking indoors, things on floors, bridges (the user, 30 Dec 2026). **[impl]**
- A bridge goes between two points, one on each bank. If its length doesn't fit, it goes in the middle with a warning that names others. It is tilted by up to 5 degrees to meet both banks (the user, 30 Dec 2026). **[impl]**
- Uneven ground under a building gets a warning; nothing flattens it unasked (the user, 29 Dec 2026). **[impl]**
- Buildings stand at the height Blizzard usually gives them (the user, 29 Dec 2026). **[impl]**
- The tool makes the holes in the ground by itself, from the building's shape, and a building can be marked as filled with earth (the user, 30 Dec 2026). **[impl]**
- A hole that would stick out beyond the building stays shut, and a warning names the nearest position that fits. The tool doesn't move the building itself (the user, 30 Dec 2026). **[impl]**
- The agent shapes the hill around a mine or cave. Nothing makes one unasked, but `find_assets` and the warnings say exactly what it has to be like (the user, 30 Dec 2026). **[impl]**
- What the first zone got wrong is fixed in the tool, one step at a time, with a commit after each: rivers, then open rocks and `find_assets`, then cliffs, then caves. Cliffs, caves and the rerun of the prompt each get a session of their own (the user, 1 Jan 2027).
- Choices such as the viewer are the user's: ask, don't settle them.

The milestones and their order are Claude's proposal, not decisions the user has made one by one.

## Verified facts

These took testing to find out, so don't assume otherwise without a new test.

**Client**

- Players can't walk up slopes steeper than about 50°. On the test ridge, the user stopped where the ground goes from 43–45° to 53° (29 Dec 2026).
- Players can walk up a step of 0.91 yards but not of 1.07, except at its corner (the user, an orc, at edges in the abbey on `MapgenHouses`, 30 Dec 2026). The files show nothing different at that corner. Our tools allow 0.9 everywhere. So a step of about a yard is no safe barrier.
- A map without a map-wide row in `Light.dbc` shows a bright green haze. Copying another map's row fixes it (confirmed in game).
- A ground texture without its `_s.blp` file shows as bright green, unless the client's `specular` setting is 0 (confirmed in game, 29 Dec 2026).
- The client crashes while loading the character list if a character is logged out on a map that its patches no longer have (30 Dec 2026).
- The client sorts models by the longest side of the upright box around them, scale and turn included: under 1, 4, 15 and 100 yards. It shows them up to 30, 100, 200 and 750 yards from the camera, and fades them out over the last 5 to 20. The `environmentDetail` setting stretches all but the first. This is what `Wow.exe` does (30 Dec 2026). It explains why the user only saw a barrel, 0.99 yards high, from close by, but a crate of 1.3 yards always. Of 152 such barrels on stock maps, 61 are under a yard too. We don't copy that: things of 0.9 yards and up are made just larger than a yard, by up to 14%, because the user wants them to show from afar. Smaller ones, such as bottles, stay as they are.
- The client sorts patches by their path, backwards. So `Data/patch-3.MPQ` outranks everything in `Data/enUS`, and our patch has to be `Data/patch-4.MPQ`. This is what `Wow.exe` does (30 Dec 2026). Before, it was in `Data/enUS`, which was enough for `Map.dbc`, because that is only there, but not for the list of minimaps, which is only in `Data`.

**Map files**

- A placed model's rotation counts counterclockwise from south. Each chunk lists every model whose bounding box touches it. This reproduces the lists for all 3,286 models on three stock tiles.
- 4-bit texture layers are drawn over each other in order, and a chunk holds at most 4 textures.
- Two stock Azeroth tiles hold 760 and 1,243 models. The fullest stock tile holds 3,576. Our test tile holds 516.
- Elwynn Forest has 7 to 9 trees per 100 x 100 yards and about as many bushes, in clumps, at scales of about 0.75 to 1.2. Trees stand at ground level up to about 25° and are sunk by a yard or more on steeper ground.
- Grass: each texture layer names a row in `GroundEffectTexture.dbc`, and the chunk header (0x40, two bits per cell) says which layer counts in each of 8x8 cells. On stock tiles that is the layer that shows most, wherever one clearly does. No client table links textures to grass, so ours is counted from all stock maps.
- The chunk header also has a bit per cell to turn grass off (0x50). Stock maps use it on about 2% of cells, mostly roads and rock. The byte is the row and the lowest bit is the westernmost cell. Where grass could grow under a floor less than a yard above the ground, stock maps turn it off in about half of the cells (4,613 of 5,774 tiles read, 30 Dec 2026). We turn it off wherever a building's floor is up to 2 yards above the ground or half a yard below. 99% of the client's grass is less than 2 yards high.

**Water** (measured on all 3,606 tiles of the four stock continents)

- Oceans store no height, and all 432,819 ocean chunks checked are at 0. Lakes and rivers are type 5 and store a height for every corner. Lava is type 7. No stock ground has slime.
- A chunk without the attributes block is deep sea, where swimmers tire and drown. We always write one, so ours never is.
- The byte that darkens water is 1.722 per yard of depth for oceans and 8.971 for lakes and rivers. Fish are where all four corners of a square are at least a yard deep.
- Stock chunks almost never hold two liquids, and AzerothCore only reads the first.

- A river only leaves out its banks where the other water is at most 0.75 yards lower. A sea covers the whole map, so it also fills every hollow below 0, and a river that passes one still needs its banks there (1 Jan 2027).

**Buildings** (measured on all stock maps)

- A building's rotation counts like a model's, and it leans to its right first, then to its front. This gives the same box for 9,114 of 9,343 upright and 1,817 of 1,839 leaning placements. The rest use files that never match, so they probably changed after they were placed.
- Each chunk lists every building whose box touches it. Unlike a model's, that box is turned with the building. This gives the same lists for all but 5 of those 10,931 placements.
- The origin is often not at ground level: the farm's is 3.1 yards below, and the guard tower's 3.3 above. 1,512 of the 1,985 buildings stand on the ground of some stock map. Of the 579 used at least three times, 387 mostly stand within a yard of their usual height.
- Buildings can't be scaled, and none shares a unique id with a model on its tile.
- No stock hut stands on a Terokkar tree. Of the 135 arakkoa huts, houses and tents, 125 stand on the ground at their usual height. The other 10 are destroyed huts and tents that are sunk deeper into it. Many are inside the box around a tree, which reaches far beyond its trunk. So there is no stock example of a building's height on another one, and ours use the height they have above the ground (30 Dec 2026).
- `terokkar_tree_micro` has level rings around its trunks, 45, 74 and 86 yards above its origin, with room for the smallest hut. The user walked up to them in the client (30 Dec 2026). Its three trunks stand at different heights: the feet of the second and third are 12 and 36 yards above its origin, so on level ground they float. Stock maps have hills there. A warning says so.
- The client doesn't show map models that stand in a building's indoor rooms (groups with flag 0x2000). Ten pieces of furniture in the abbey's Hall of Arms stayed invisible (the user, 30 Dec 2026), while barrels in huts without indoor rooms showed. Blizzard avoids it too: in 317 stock buildings with indoor rooms, 97 map models stand on floors of outdoor groups and 2 in indoor rooms. So such things go into a copy of the building.
- Bridges stand by the ends of their decks, not by their origins. Of 484 ends of stock bridges whose tile we read, 412 are within 1.5 yards of the ground, and the typical one is 0.1 above it (30 Dec 2026). Few decks are quite level across, so we lift a bridge by up to 0.3 until its first planks are 0.1 above the ground. Before that, the user saw ground between them. Most others lead to a cliff or another building, or are sunk by 2 to 4 yards. Blizzard tilts 77 of its 280 bridges, 60 of them by up to 5 degrees.
- Bridges with piers stand on them: of 416 piers of stock bridges, 398 are in the ground (30 Dec 2026). A pier goes down at least 7 yards below the deck and has a broad base, which leaves out ropes and arches. The rule comes from the model alone. The user had seen two bridges on `MapgenBridges` whose piers hung over a gorge that was too deep; the rule finds both.
- Shape doesn't tell a bridge from other buildings: 94 of 300 random ones, such as farms, walls and docks, have a way from one end to the other too. So whoever places one says so with `between`.
- Over a gorge as wide as their length and no deeper than their piers, facing any way and with banks up to 4 degrees apart, 92 of the 98 bridges can be crossed. The other six are two ruins, two that lead uphill, a landing stage with a railing across its end, and a rope bridge that sags into the bank (30 Dec 2026).
- Furniture in stock buildings: every piece is listed by a room, its colour is mostly close to that of the nearest piece in the room, and the last byte of the colour is 255. The header may count more pieces than there are. The minimap of indoor rooms goes by the building's file name, in `md5translate.trs`, so a copy needs lines of its own.
- Walls that are meant to stand in the ground are open at the bottom, with nothing of the building below them. Of 4,376 such feet of upright stock buildings, 98.8% are in the ground (30 Dec 2026). `src/feet.rs` has the rule. It comes from the model alone (the user's idea), and stock maps only served to check it. It isn't about trees: on level ground, 23 of 985 ordinary buildings get the warning, and following it is enough for 19 of them.
- Of 1,495 solid pieces of furniture on floors of stock buildings, 5% go more than half a yard into a wall, or more than 30% of their size. 8 to 10% stand that far in other furniture, mostly chairs under tables. So only walls get a warning (30 Dec 2026). It found six torches on `MapgenTrees` that nobody had noticed.
- Working doors aren't part of ordinary buildings, only the openings. This goes by the names of their furniture.
- The fullest stock tile has 63 buildings.
- Of 1,617 openings between rooms that are about the size of a door, 99% are at least 2 yards wide and half at least 3.8. Only 705 buildings mark such openings, so they are no way to find doors.
- Indoors, the ground is split into columns of about a quarter of a yard. Twice that is too coarse: one of two farms came out shut. With steps measured from floor to floor, turning a building changes the area that can be reached by 0.2% to 4.4%, on six test buildings at five angles.

**Rocks** (measured on the client's models, 1 Jan 2027)

- Many rocks are open on a side, because they are made to stand in a cliff. The client draws opaque triangles from one side only, unless the material says both (flag 4), so players see through them there. Corners go round to the left as seen from the front, as in buildings.
- `src/shell.rs` draws a model from 36 directions and measures how much of it can be seen through. Closed rocks come out at exactly 0. Leaves and other cut-out triangles count as cover. A solid model is open if that is a third of what shows on level ground, and at least a square yard: 110 models, 25 of them rocks by name.
- Blizzard sets the open side into the ground. On all stock tiles, 8% of 2,218 placements of such models show 3 square yards or more of it, and 2 of the 67 placements of the jungle's three rocks. So that is when a warning comes. With a lower bar for what counts as open, tree roots and crystals get false alarms, because other models stand around them.
- `stranglethorncliffrock01` to `03` show 179, 164 and 184 square yards, all at their front. `elwynncliffrock03` to `05` have the same shapes. `elwynncliffrock01` and `02` are closed.
- Closed rocks that suit a jungle: `sholazar_rocka` to `rocke`, and the rocks of Un'Goro and the Swamp of Sorrows. What `find_assets` says of every model in the client is `survey/rocks/open_models.tsv` in the handoff. The older `rocks.tsv` there only counts open edges, which finds many that nobody would notice.

**Holes in the ground**

- The chunk header has 16 bits at 0x3c, one for each square of 8.33 yards. The lowest is the north-west one, and they go east first. Of 7,765 stock holes in chunks where the ground cuts through an open room of a building, 4,324 are on such a square that way, and at most 2,539 in any other order (30 Dec 2026).
- The rule for where to open comes from the model alone: the ground runs between a floor and its ceiling, and players could walk into rooms below the ground if it didn't. It also finds wrecks and ruins that Blizzard leaves full of earth, such as all 58 placements of the four most common shipwrecks. So `filled` is there for those.
- A hole that is safe can still be wrong. On the first `MapgenCellars`, the user saw the void beside the mine's exit, a square pit in the hill above it, and ground across half of the cellar stairs, where a strip 1.5 yards wide had been left free (31 Dec 2026). So a hole now has to pass four tests:
  - Nobody can fall out of the world there.
  - Nobody can see the void through it, from anywhere a player or the camera can be. `src/ground/sight.rs` follows lines of sight, and knows that the client draws most walls from one side only. Of 526 stock holes over rooms, 352 show at most half a square yard of void and 442 at most two. Blizzard hides some of it behind loose rocks. Ours may show 1; the slit that the user saw was 1.1.
  - It makes no pit deeper than 3 yards outside of the rooms. 495 of those 526 have at most 2 square yards of that.
  - No ground that shows is left beside the open part of a room, for more than a yard. Stock inns never have any on their stairs; stock caves have some over ledges at their sides.
- The lip of a cave's mouth goes far below its floor. At most stock dens, the ground is about 2.2 yards above the lip, and half a yard to a yard below the floor behind it. So we take the floor behind the lip, less half a yard. The first version took the lip, and the den stood 2.5 yards too high (the user, 31 Dec 2026).
- Blizzard's dens lie in mountainsides, not in hills with a front: around 26 of them, the ground is flat up to about 17 yards behind the lip, then rises by 1.0 to 1.3 yards per yard, on over the rock and far beyond it, and is a bit higher at the sides. Our flat hills left the rocks standing free, with trenches and spikes of ground between them (the user, 31 Dec 2026). On a slope like Blizzard's, a den opened at the first try with every start and steepness that we tried.
- Blizzard's hills start where the rooms of a cave get a roof, 18 yards behind the mouth of a den. `find_assets` says how far that is. Whether a cave then fits depends on how it lies on the grid, to within a yard, so the tool tries up to 24 places.
- An inn that is put down anywhere would leave about 35 square yards open. Of 16 stock inns with holes, 14 face along the grid.
- A level floor just below the ground shows grass, and only where the camera looks outdoors through a door or a window. On stock maps, only 3 of 486 placements have a hall like that, all of them inns, and Blizzard dug 6 to 8 holes under each. We lift such a building instead, by up to 0.3 yards, until the floor is 0.1 above the ground. On level ground that concerns 5 of 579 buildings (31 Dec 2026).
- The rock over a cave's mouth is an open sheet at its back. At all stock dens and nearly all other stock caves, that edge is in the ground along its full length. A warning says how high the ground has to be (31 Dec 2026).
- What makes a building a cave is that nothing covers its ceilings from above. In mines, dens and tunnels, that is more than 0.4 of their rooms, in ogre mounds 0.26, and in nearly all other buildings less than 0.2.
- On Blizzard's own ground, 33 caves with holes in a sample: 17 open as they stand, 9 a few yards away, 6 not at all. At dens, the squares that our rule asks for are nearly always the ones that Blizzard opened. The rule is stricter than Blizzard, because it doesn't count on loose rocks to hide a gap (31 Dec 2026).
- Of 36 cellars and crypts put on level ground at random, 12 fit at the place that the warning names, and 24 nowhere near: most of those, such as dwarven houses, are made for a hillside. Of 20 caves in a mountainside made from what `find_assets` says, 14 open; the other six are oubliettes and dwarven houses, which only count as caves by their ceilings (31 Dec 2026).
- AzerothCore's pathing data for `MapgenCellars` agrees with ours below the ground: of 317 floors that either reaches away from walls, both reach 310. On the first version it didn't reach the inn's cellar, and we took that for a quirk of its grid. In fact it was the ground on the stairs, which the user then ran into. So a disagreement there is worth following up (31 Dec 2026).
- 12% of the stock chunks with holes list no building, so `check.py` can't demand one.

**AzerothCore**

- Its extractor only takes the furniture set that a placement names, not the basic set that comes with it.
- Players swim where water is deeper than 0.75 of their height, about 1.5 yards. Lava burns.
- Its extractor lets the shared archives outrank the locale ones, as the client does with patches. A map with the folder name of a stock one, such as `Test`, comes out as the stock one.
- Its pathing data allows slopes up to 60°, so creatures may cross some that players can't.
- After any change to ground or objects, the server needs new files for that map as well as the client patch. Run `map_extractor` and `vmap4_extractor` on a client with the patch installed, then `vmap4_assembler`, then `mmaps_generator <map id> --config <mmaps-config.yaml>`. Copy the map's files from `maps`, `vmaps` and `mmaps` into the server's data folder.
- A new map id also needs a row in the server's own `dbc/Map.dbc`. The client patch holds one map, so keep the rows of the others when adding it.
- Don't use `apps/extractor/extractor.sh` for this: it deletes the existing data folders first.

## Foundations

The original plan named six things to design in from the start, because adding them later is expensive.

| Foundation | Status |
| --- | --- |
| Stable ids for every feature and placed object | **[impl]** for everything in the spec. Each scattered thing has one too, made from its place on a fixed grid. |
| Provenance: which features shaped each spot | Partly. `inspect` and `find_route` work it out for ground height on request, but not for textures, and nothing is recorded per chunk. |
| A seed per feature, so changing one doesn't reshuffle the others | **[impl]** for noise and scatters. |
| Revisions with diff and undo | **[impl]** for the spec. A diff names features and values, not the ground that changed. |
| Overrides and locks: local tweaks, and approved areas later runs leave alone | Moving, changing or removing one thing in a scatter is **[impl]**. Locks come with the review app. |
| Rebuilding only what changed, with a list of changed chunks | Not built. A wooded map of 16 tiles takes a few seconds to rebuild, so it can wait for bigger maps or the review app. |

## Milestone 2: a small zone from a short description

You write something like "a wooded valley with a lake and a small village", and the agent builds it on about four tiles.

**Done when:** the agent builds such a zone from one paragraph, with no help and no screenshots. The checkers pass, `find_route` confirms that every place meant to be reached can be, and the user walks it in the client.

| Step | What it adds | Done when |
| --- | --- | --- |
| **2a Forests and ground cover** **[impl]** | One spec entry fills an area with trees, rocks or bushes at a given density, keeping off roads and steep slopes. The client's own grass is turned on. | Hundreds of objects come from one entry. Moving or removing one tree leaves the rest in place. |
| **2b Revisions and undo** **[impl]** | Every change is a revision with a diff. A large change is one revision, so one undo reverses it. | Any earlier state can be compared and restored over MCP. |
| **2c Water** **[impl]** | Lakes, rivers and coast, and lava. Queries tell walking from swimming. | Water looks right and can be swum in the client, and the server agrees where it is. |
| **2d Buildings from the outside** **[impl]** | Any building can be placed on the ground. It is solid, scatters keep off it, and furniture can be chosen. | The buildings look right in the client, and routes lead around them. |
| **2e Indoors** **[impl]** | Floors, stairs and doorways, then bridges. Things can stand on a building's floor. | A player can walk in and upstairs, and `find_route` gives the same way. |
| **2f Underground** **[impl]** | Holes in the ground, for cellars, mines and caves. | A player can walk into a mine and a cellar, and `find_route` gives the same way. |

Our answers for `MapgenHouses` were compared with AzerothCore's pathing data at 5,140 random floors (30 Dec 2026). Both reach 1,490 and neither reaches 3,206. Only we reach 175, of which 145 are narrow strips along walls and edges. Only AzerothCore reaches 269, of which 203 are in the shipwreck: it allows steps of up to 1.6 yards.

### The first zone: Diamond Hollow

The prompt (31 Dec 2026): "Use the wow-mapgen tools to build a new map on 12 tiles: a wooded valley with a lake and a small village. Then, let it transition into a jungle filled with lakes an diamond and mushroom filled deep cavern. Don't change the tool's code and don't ask me for help. Build it, check it, and tell me when it's ready to install."

It was built with no help, and passed every check. In game, the user found it slow to make, with too few kinds of rock, rivers that end before their lakes, and bare cliffs. From the run's log and the built map (1 Jan 2027):

| Phase | Time | Tokens |
| --- | --- | --- |
| Looking up models and textures | 1.7 min | 149k |
| Getting the cave to open | 11.4 min | 100k |
| Writing and fixing the map | 6.4 min | 70k |
| Final build and server files | 2.6 min | 18k |

- **Time:** 13 of the 22 minutes went to waiting for commands, mostly scripts that the agent wrote to try hill shapes around the cave. `find_assets` took about one, nearly all of it to work out the rooms and mouths of buildings, again at each call. Reading models takes well under a second.
- **Tokens:** half are the output of commands, a quarter is `find_assets`, and a fifth is what the agent wrote.
- **Rocks:** all 58 in the jungle are of the three open kinds. Nothing said so, and a search for "stranglethorn rock" finds no others.
- **Rivers:** each was made of a `level` for its banks, one for its bed, and a `water`. The round end of the banks reached into the lake and filled it up to 2.5 yards above the water, at all four ends. Nothing warned of it.
- **Bare slopes:** the mountainside over the cavern is an even 46°, and trees stopped at 44°. Of the border, 42% is steeper than 50°, with 0.1 things per 10,000 square yards, against about 30 on level ground. `bare_slopes.py` beside the rock list measures this.

| Step | What it adds | Done when |
| --- | --- | --- |
| **3a Rivers** **[impl]** | One `river` makes the bed, the banks and the water, and opens into lakes. A warning if dry ground cuts a river off. | The rivers of Diamond Hollow reach their lakes, and the old ones get the warning. |
| **3b Rocks and lookups** **[impl]** | `find_assets` says which rocks are open, and a warning says when an open side shows. The instructions ask for several kinds of rock, also from similar zones. Shorter and faster `find_assets`, without leaving anything out. | The jungle rocks of Diamond Hollow get the warning, and stock maps mostly don't. |
| **3c Cliffs** | An option for steep slopes: open rocks set in with their backs buried, a rougher surface, several rock textures, and bushes on ledges. A warning for large bare slopes. Needs 3b. | The user finds the border and the mountainside good in game. |
| **3d Caves** | Placing a cave can make its hill too, when asked. Nothing makes one unasked, as decided above. | A cave opens in one step, without trying out shapes. |
| **The same prompt again** | | Time, tokens and looks are compared with the table above. |

## Review app (after milestone 2)

The flow: open a map, select something, type a change, compare before and after, then accept, refine or undo. The design below is proposed, apart from the user's requirements above.

- The app and the agent use the same map service and revisions. Neither edits files directly.
- A selection is sent as data: map, revision, area, and the ids of the features and objects in it.
- Every request has a scope that the app shows: a selection, a feature type, a zone or the whole map. With nothing selected, it is the whole map.
- Before a whole-map change, the agent shows a short plan. Afterwards the app shows what changed, and one undo reverses all of it.
- Locked areas stay as they are, and conflicts with local tweaks are reported.
- The checks run on every requested change.

**Viewer** (open, the user's choice)

| | Web viewer | Noggit Red fork |
| --- | --- | --- |
| Drawing 3.3.5 maps | Must be built or adapted | Already there |
| Selecting, requesting, comparing | Built for this purpose | Added to a large Qt/C++ codebase |
| Drawing maps for the agent, with no window | Possible with the same renderer | No such mode found |
| Hand edits | Only through the spec | Noggit's tools would bypass the spec, so they must be disabled or their changes imported |
| License | Free choice | GPL3 |

Claude leans web, because the app is mostly about selecting, requesting and comparing. Noggit is better if the true in-game look matters most early on. The Noggit facts come from an older public fork, so recheck them before choosing.

## Risks, open questions, roadmap

The largest risk is quality: a map can pass every check and still look empty or artificial, and the agent can't see that.

**Risks**

- Maps look artificial: compare object density, slopes and texture use with stock zones. Later, add images drawn without a window for the agent to review.
- The agent's answers and the game files drift apart: checkers that share no code with the generator read the built files.
- Client and server get different versions of a map: extract the server files from the same build that goes into the client. This nearly went wrong on 29 Dec 2026, when a map changed between testing and installing.
- `warcraft-rs` changes or has faults: it is pinned to one commit, and its output is compared with stock files.
- Maps outgrow full rebuilds: maps are capped at 16 tiles until only changed parts are rebuilt.

**Open questions**

- [x] Do indoor routes work in the client? Yes, to the top of the guard tower and to the abbey's upper floor (the user, 30 Dec 2026).
- [x] Do buildings stand at the right height in the client? Yes, all eight on the test map, one of them leaning and one on a hillside. A chosen furniture set shows, and furniture blocks players (the user, 30 Dec 2026).
- [x] How should things get into indoor rooms? In a copy of the building with its own furniture (the user, 30 Dec 2026). A copy of the abbey is 1.1 MB (0.6 packed), half of the 787 buildings with indoor rooms are under 0.6 MB, and Stormwind is 38 MB (20 packed).
- [x] Do copies of buildings look right in the client? Yes: the new furniture shows, is lit like the room and blocks players, and the building's own is still there (the user, 30 Dec 2026).
- [x] Does a copy's minimap show, now that the patch is in `Data`? Yes (the user, 30 Dec 2026).
- [x] Do bridges look right in the client, and can players walk over and swim under them? Yes, all six on `MapgenBridges`, one of them tilted. Two had piers in the air, which gets a warning now (the user, 30 Dec 2026).
- [x] Why does a barrel vanish when the camera moves (the user, 30 Dec 2026)? It is under a yard in size: see Verified facts, Client.
- [ ] Should a bridge be able to lead from one building to another, such as between two giant trees? `between` only takes points on the ground.
- [ ] Should maps have objects that players can interact with, such as chairs to sit in, doors, chests, mailboxes, ore and herbs, or portals? Models in a map or building are only scenery. Whatever reacts to a click is a game object that the server spawns from its database, often with the same model: AzerothCore has 2,185 kinds of chair with the model of our wooden one. So they would belong with creatures and quests, below.
- [ ] Should there be deep sea that tires swimmers, to keep players from the edge of the map?
- [x] Do holes look right in the client, and can players walk down into cellars, mines and caves? Yes: the inn, the mine, the den and the crypt on `MapgenCellars`, and the filled wreck (the user, 31 Dec 2026). It took four versions of the map, see Holes in the ground.
- [x] Why did the inn and the character vanish at some camera angles (the user, 31 Dec 2026)? Its sunken hall is 0.16 yards below the ground, so grass showed on the floor. Whoever stands on it is outdoors to the client, which then stops drawing the rooms. Such buildings are lifted now.
- [ ] Should pits that players can only jump into, such as the small oubliette, be opened too? Routes don't drop down, so the tool can't tell them from hollow foundations.
- [x] Should 2c (water) come before 2b (undo)? Yes (the user, 29 Dec 2026).
- [ ] Should a map have different sky, fog, zone names and music in different places? The whole map shares one of each today.
- [ ] Web viewer or Noggit fork?
- [ ] Does a "complete map" include creatures, NPCs and quests? They live in AzerothCore's database, not in the map files, so they would be separate work.
- [ ] Should installing a map be one command or MCP tool? It takes many manual steps today (see Verified facts), and a run with no human needs it.
- [x] Do forests and grass look right in the client? Yes, on both maps (29 Dec 2026).
- [x] Does the 3.3.5a client load our files? Yes: ground, textures, light, collision and the patch all work (29 Dec 2026).
- [x] Do server and agent agree on where players can walk? Yes: AzerothCore's pathing data gives the same two areas on the test map, within 1% in size.

**Testing**

- Rust unit tests for the spec, ground, routes, models and DBC files.
- `tools/test_check.py` and `tools/test_server.py` test the checker, the server's answers, buildings and undo.
- `tools/check.py` and `tools/check_mpq.py` run on every build. Each new rule must also pass on stock maps, or the rule is wrong.
- `tools/test_server.py` also walks 60 routes into buildings over the triangles in the game's files, with code of its own. It compares things on floors with the same triangles, before and after their buildings are moved and turned.
- `render.py`, in the handoff's `checks/render`, draws what a camera sees in the built files, with the void in blue. It showed the faults of the first `MapgenCellars` from the user's own viewpoints. `walk.py` looks around along the ways into buildings and counts the views of the void. It showed all three faults that the user had found, from the same places.
- It also reads the holes from the files, walks routes down into a cellar, a mine and a crypt, and checks that players can't fall through beside them.
- AzerothCore's extraction and pathing tools, as a second opinion on walkability.
- In game: the user reports results.

**Roadmap**

1. One generated tile that loads in the real client, made entirely over MCP. **Done 29 Dec 2026**: the user confirmed in game that the pass can be walked, the ridge can't be climbed and the light is right.
2. A small zone from a short description: 2a forests and ground cover (**done 29 Dec 2026**, seen in game by the user), 2c water (**done 29 Dec 2026**, seen in game by the user), 2b revisions and undo (**done 29 Dec 2026**), 2d buildings from the outside (**done 30 Dec 2026**, seen in game by the user), 2e indoors (**done 30 Dec 2026**, seen in game by the user), 2f underground (**done 31 Dec 2026**, seen in game by the user). The first zone, Diamond Hollow, was built from a prompt on 31 Dec 2026 and installed. What is left is what it got wrong: 3a rivers (**done 1 Jan 2027**, seen in game by the user), 3b rocks and lookups (**done 1 Jan 2027**), 3c and 3d, and the same prompt again.
3. Review app, with minimap images, since both need maps drawn from above.
4. Later: more than 16 tiles, and several maps in one patch.

Out of scope for now: creatures, NPCs, quests and objects that players can interact with, until the questions above are answered.
