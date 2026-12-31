# Darksiders 2 Modkit

Toolkit for modding a local, legally-owned Darksiders II Deathinitive Edition
installation (single-player, offline).

## Screenshots

The native **Command Menu**, designed from a Google Stitch concept. Use the
left rail, click a tool card, or press `1`–`6` to jump straight to a tool:

![Command Menu](screenshots/command-menu.png)

The original Stitch design: [concept screenshot](screenshots/command-menu-stitch.png)
and [design notes](docs/stitch/README.md).

The modkit GUI: scan and apply `mod.toml` mods, restore the stock backups.

![Modkit GUI](screenshots/modkit.png)

The map editor: placed objects by class, room meshes, and per-object
position/rotation editing.

![Map editor](screenshots/map-editor.png)

The Map workspace now uses a compact icon rail and hides the global log by
default, leaving a full-height viewport. The inspector opens in a right-hand
column only when an object is selected. Use the `Log` checkbox to bring the log
back; Home and the other tabs keep the full navigation rail.

Dragging a map marker onto a new ground location (pending until **Save
worlds.bin**):

![Dragged map object](screenshots/map-drag-save.png)

The native texture slot inspector/previewer and named resource browser:

![Textures tab](screenshots/textures.png)

![Resources tab](screenshots/resources.png)

## Rust toolkit

Prereqs: Rust 1.9x (`cargo`). The game's `media/` folder is located
automatically at `Game/Darksiders II Deathinitive Edition/media` or
`game/media`, or via the `DS2_MEDIA` env var.

```sh
cargo build --release
cargo test --release                 # unit tests + real-file round-trip tests
cargo run --release -- list          # list manifest assets
cargo run --release -- extract characters/death
cargo run --release -- repack  characters/death
cargo run --release -- upak-replace characters/death media/_modkit_work/death_repacked.obpk  # any size
cargo run --release -- obsp-list Brute
cargo run --release -- obsp-show Brute       # parsed properties of a class
cargo run --release -- obsp-show Z2_LD_EncounterList
cargo run --release -- obsp-set Brute ExperienceValue 999   # in-place patch (creates .bak)
cargo run --release -- obsp-set Z2_LD_EncounterList "Encounters[0].Waves[0].Spawns[0].SpawnCountMin" 5
cargo run --release -- obsp-set PossessedBehavior "XPNeededByLevel[2]" 15000   # map element (int key)
cargo run --release -- obsp-set MapManager "MapParams[Fullmap].ViewWidth" 40000 # map element (string key)
cargo run --release -- obsp-dump Brute       # payload -> media/_modkit_work/obsp_Brute.bin
cargo run --release -- obsp-import Brute media/_modkit_work/obsp_Brute.bin  # replace payload (any size)
cargo run --release -- apply mods/example-tougher-brutes/mod.toml          # apply a mod
cargo run --release -- hash ExperienceValue        # crc64 of a name (game hash)
cargo run --release -- obsp-add-prop Brute MaxSimultaneousSpawns 6  # add a new property
cargo run --release -- obpk-unchunk media/_modkit_work/armor.obpk media/_modkit_work/armor.dec
cargo run --release -- obpk-repack media/_modkit_work/armor.obpk media/_modkit_work/armor.dec out.obpk --exact
cargo run --release -- obpk-probe out.obpk         # chunk/stream sanity check
cargo run --release -- armor-body CJ.obj media/_modkit_work/armor.dec media/_modkit_work/armor.dec.stock
cargo run --release -- head-remap media/_modkit_work/death.dec media/_modkit_work/death.dec.stock
cargo run --release -- dds-extract media/_modkit_work/armor.dec media/_modkit_work/armor_textures
cargo run --release -- dds-inject  media/_modkit_work/armor.dec media/_modkit_work/armor_textures
cargo run --release -- tex-bake stock.dds out.dds atlas.rgba      # or: --fill 128,128,255
cargo run --release -- tex-bake stock.dds out.dds atlas.rgba 2048 2048  # bake at a new size (DXT1/DXT5)
cargo run --release -- tex-rebuild world/environments/Zone_01/zone01_town out.obpk 10=t10_2048.dds  # resized texture(s) -> rebuilt OBPK (no game write)
cargo run --release --bin ds2-modkit-gui   # graphical toolkit
cargo run --release -- world-dump            # worlds.bin + worldnodes64 overview
cargo run --release -- world-show z2_world   # world tree (regions/sky)
cargo run --release -- world-objects z2_world spawnpoint 10  # placed objects
cargo run --release -- world-get 0xFF1A8A 11804 "Root.Objects[0].Position[2]"
cargo run --release -- world-move 0xFF1A8A 11804 "Root.Objects[0]" X Y Z [--write]
cargo run --release -- room-materials environments/world_z1_ld_rm00 [out.obj]  # batch -> material colors (+OBJ/MTL)
```

The GUI has a **Map tab** (worlds, placed objects in a 3D view, edit
X/Y/Z/rotation, Save worlds.bin with a `.bak`, room meshes with per-batch
material colors via the **Materials** button). **Drag any coloured marker**
to move that object on its horizontal plane; dragging empty space still orbits
the camera. The prop preview follows pending moves, and **Save worlds.bin**
writes atomically, then reloads the saved positions.

**Moving around the map:** hover the viewport and use `WASD` to glide forward,
back, left or right; `Q`/`E` move down/up and `Shift` boosts speed. Speed scales
with zoom so crossing the whole world takes seconds, not minutes. `W` and the
on-screen `Fwd` button now move toward the scene. Left-drag orbits, right/middle
drag pans, and the wheel zooms. Keyboard input is ignored while typing in a
field. The camera is upright (zero is the ground, not the ceiling).

**First person:** **First person walk** (control `walk`) uses mouse-drag look,
human-scale `WASD`, `Shift` run, and ground-height following.
**First person fly** (control `fly`) is the six-axis camera for surveying:
drag to look, `WASD` moves along the pitched view, `Q/E` moves down/up, and
`Shift` boosts. The viewport HUD and control `camera` show the exact eye
position; `flypos x y z [yaw pitch]` sets it, while `walkpos x y z` teleports
the walker. Clicking the active first-person button again returns to orbit mode.

**Large worlds:** **Load nearby rooms** keeps a bounded window of the 48 rooms
and 4,096 `.2`/legacy prop placements nearest the camera. Flying far enough automatically replaces that
window with the next nearby set, so `world` (167 room assets, 11.7M triangles)
stays responsive without loading everything into RAM. Bad vertices from
malformed outdoor room batches are discarded before they can corrupt the camera.
Map textures use 512px previews, and the renderer uses perspective-correct UVs,
bilinear filtering, alpha cutout and directional lighting. Use the `markers`
checkbox to hide the remaining object dots while inspecting scenery.

**Tri-Stone:** the **Tri-Stone view** button (or control command `tristone`)
selects the real Z1 town world (`world`) and frames the forge statue from the
stair approach at `(3200, -19904, 14650)`, looking south. Match placed objects
to decoded meshes by their exact name after stripping instance suffixes — a
short shared prefix such as `z1_town` must not steal a placement. The prop
scan also reads `z1_modularset` group models (stairs/columns) and the compact
`world_z1_twn_rm02` record's three index lists, shared float positions and
stride-48 UVs. Terrain is decoded from the tile's `.tnode` member: 17×17
float height chunks are matched to the `.thrnode` node mask and placed on the
16×16 node grid, replacing the old flat plaza slab. The chunks use the
existing stone preview material rather than the terrain layer blend.

The **Textures tab** is a native texture workflow: pick an asset, **Scan
textures**, choose a DDS slot, preview it (DXT1/2/3/4/5, BC4/BC5 and raw
layouts; colour, opaque and alpha views), **Export DDS**, or **Import
image...** from PNG/JPEG/TGA/BMP/DDS. Import bakes the image into that existing
slot, rebuilds and verifies the OBPK, replaces the asset in its pak, and keeps
backups. Replacements are supported for DXT1/DXT5 slots; other layouts are
preview/export only. Transparent images are refused for DXT1 (use a DXT5 slot)
because DXT1 cannot preserve that alpha. The CLI `tex-bake` can bake an RGBA
dump into a DXT1/DXT5 DDS at new power-of-two dimensions (full mip chain), and
`tex-rebuild` puts such a DDS into an existing slot while resizing the OBPK
member table (single-stream and chunk-per-member packs) and verifying the
result decodes back. The Textures tab still writes same-size slots only. This
edits existing texture slots, not new game resources.

The **Resources tab** reads named OBPK member tables (both single-stream and
chunk-per-member packs), filters by name/type and extracts the selected member
to a folder without overwriting existing files.

Large chunked packs are processed in memory: armor-sized assets can take
several seconds and a few GB of RAM per scan/apply. Ordinary map, character and
prop assets are much smaller. Pak rebuilds themselves stream to a temporary
file instead of loading the whole pak into memory.

The GUI has a TCP control channel on `127.0.0.1:47777` (`DS2_GUI_PORT`
overrides) for automation:
`powershell -File tools/gui-cmd.ps1 -Command "world z2_world"` /
`"shot out.png"`. Commands: `tab world classes class only all list select
move moveby rotate revert revertall save fit camera target selected props
info log shot meshload meshclear meshtoggle meshinfo meshworld meshprops
meshmats meshtex texscan texslots texpreview texexport texapply resscan
reslist resextract resstatus`. `tools/gui-screenshot.ps1` /
`tools/gui-input.ps1` capture and click the window.

Chunked OBPK payloads (e.g. `items/armor`) are `[u32 usize][zlib]` sequences.
`obpk-repack --exact` keeps every chunk's compressed size (padding with empty
deflate blocks) so the rebuilt file has the exact stock size — the engine
rejects re-chunked armor payloads otherwise. `armor-body` / `head-remap`
remap a replacement mesh's vertices into stock vertex slots so the per-index
skin binding stays coherent.

A mod is a folder with a `mod.toml`:

```toml
name = "example: tougher brutes"

[[patch]]
entry = "Brute"
property = "ExperienceValue"
value = "100"

[[import]]
entry = "Brute_NoXP"
file = "payloads/brute_noxp.bin"   # relative to mod.toml

[[asset]]
asset = "characters/death"
file = "payloads/death.obpk"       # replaces the asset inside media.upak
```

Multiple `[[asset]]` entries are applied in a single pak rewrite. `apply` is
all-or-nothing: every patch/import/asset file is resolved first, then
`scripts.obsp` is rebuilt once and assets are injected, each rewritten file
getting a one-time `.bak` backup.

Work products land in `media/_modkit_work/`: carved `.obpk`, decompressed
`.dec`, extracted `_textures/`, and `<name>_repacked.obpk` that can be placed
back into the game (see docs for the upak/manifest repack step).

## Layout

- `src/pack/manifest.rs` — `manifest.bin` v13 parser (paths, packages, file entries)
- `src/pack/upak.rs` — carve assets out of `media.upak` / `maps.upak`, resize-safe asset replace (manifest offsets patched)
- `src/pack/obpk.rs` — OBPK container decompress/compress, chunked payload scan/unchunk/repack (`--exact`)
- `src/pack/dds.rs` — DDS find/size/extract/inject (same-size texture replacement)
- `src/pack/texbake.rs` — BC1/BC3 DDS re-baker (raw RGBA or flat fill, box-filter mips)
- `src/characters/mesh_body.rs` — CJ body writer: stock-slot vertex remap + UV atlas + arm repose
- `src/characters/mesh_head.rs` — CJ head (mask / maskless) stock-slot vertex remap
- `src/obsp.rs` + `src/obsp/container.rs` — scripts.obsp container: name table, entry index, payload access, resize-safe rebuild
- `src/obsp/payload.rs` — payload property parser (v1 + BOD families) + in-place value patcher
- `src/dsave.rs` + `src/dsave/{model,parse,write,items}.rs` — `.dsav` save parse/write + item summaries/edits
- `src/modkit.rs` — mod manifest (`mod.toml`) loader + transactional apply, asset extract helper
- `src/map/worldmap.rs` — `worlds.bin` / `worldnodes64.bin` parsers + placed-object enumeration (world-space Position/Rotation)
- `src/map/roommesh.rs` — room payload (`environments/world_*`) glomm batch decoder (positions/indices/UVs)
- `src/map/propmesh.rs` — media env asset prop meshes + material colors
- `src/map/roommat.rs` — room batch -> material binding by triangle-shape fingerprints against zone media source meshes
- `src/pack/texture_edit.rs` — DDS slot inspection, image-to-DDS bake, one-slot injection, verified OBPK rebuild and safe pak replacement
- `src/pack/obp_table.rs` — Deathinitive OBPK member table (names, type IDs, offsets, both payload variants) and safe extraction
- `src/bin/ds2-modkit-gui.rs` — egui desktop GUI (mods / save / map / assets / textures / resources / status) + control server
- `src/bin/ds2-modkit-gui/textures.rs`, `resources.rs`, `mapdrag.rs` — Textures/Resources tabs and viewport drag math
- `src/cursor.rs` — shared little-endian byte reader
- `mods/` — example mods (`example-tougher-brutes`, staged `verify-*` mods)
- `tools/verify-in-game.ps1` — apply/restore staged in-game verification mods
- `tools/` — earlier Python research tools (kept for reference)

## Credits

DDS preview decoding and the named OBPK table/extraction browser are Rust ports
of features from [Darkstractor](https://github.com/BOTProT800/Darkstractor) by
BOTProT800 (MIT). The Python program is not bundled or needed at runtime. See
[the port notes and license](THIRD-PARTY-NOTICES.md).
