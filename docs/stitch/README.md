# Stitch command-menu design

The native **Command Menu** in the modkit was designed from a Google Stitch
concept and then implemented in Rust/egui.

- Stitch project: `3136929075674673293`
- Open in Stitch: <https://stitch.withgoogle.com/projects/3136929075674673293>
- Generated screen: `df3cdc776b73490fbb1c866920fdadc3`
- Exported concept HTML: [command-menu.html](command-menu.html)
- Generated concept image: [command-menu-stitch.png](../../screenshots/command-menu-stitch.png)
- Implemented native screen: [command-menu.png](../../screenshots/command-menu.png)
- Native implementation: `src/bin/ds2-modkit-gui/home.rs`

## Direction

Dark gothic-industrial utility, with obsidian surfaces (`#0d0f14`, `#151922`,
`#1d2430`), warm parchment text, ember-amber primary actions (`#ff9a3c`) and
ice-cyan live data (`#73d7e8`). The menu avoids ornamental clutter and keeps
every tool one click or number key away.

## Native port

The Rust version keeps the design's layout and palette: a slim left rail,
dynamic media stat chip, "Continue where you left off" card, 3x2 tool-card
grid, quick actions, and backup status. It uses live modkit state (world
count, loaded world, object count, asset count) instead of the concept's
sample values. Keys `1` through `6` jump to Map Editor, Textures, Resources,
Save Editor, Mods and Status while Home is open.
