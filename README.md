# wow-mapgen

Generates World of Warcraft 3.3.5a maps from code, with the aim of letting an AI agent build complete maps over MCP.

So far it writes one test tile: a hill, a ridge, two blended textures and a tree. It opens in Noggit 3 and loads in the 3.3.5a client on an AzerothCore server, where you can walk on it and the tree blocks you. The map-wide light was added after that test and hasn't been seen in game yet. There is no map spec or MCP server yet.

## Use

You need Rust, Python 3 and a stock 3.3.5a client (enUS). The client is only read, never changed.

```bash
cargo run --release -- build "<client folder>" out
python3 tools/check.py out MapgenTest
python3 tools/check_mpq.py out/patch-enUS-4.MPQ out
```

The client patch is `out/patch-enUS-4.MPQ`, which belongs in the client's `Data/enUS` folder. It holds the same files as the rest of `out`.

`out` is laid out as a Noggit project folder. Noggit has to load it from a Windows drive, because it mixes upper and lower case in file names and WSL paths are case-sensitive.

`tools/check.py` treats slopes up to 50° as walkable. In the client, a player walking up the test ridge stopped where the ground goes from 43–45° to 53°, which fits that limit. AzerothCore's `mmaps_generator` allows up to 60°, so creatures may cross slopes that players can't.

`tools/check.py` reads the raw bytes and shares no code with the generator. It also accepts Blizzard's own maps, which is how to confirm that a new check is right:

```bash
cargo run --release -- extract "<client folder>" stock 'World\Maps\Azeroth\Azeroth.wdt' 'World\Maps\Azeroth\Azeroth_32_48.adt'
python3 tools/check.py stock Azeroth
```
