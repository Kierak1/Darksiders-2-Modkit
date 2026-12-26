# Darkstractor: ported features and attribution

Several read-only asset features in the Rust modkit are ports of
[Darkstractor](https://github.com/BOTProT800/Darkstractor) by BOTProT800, from
the [Nexus Mods page](https://www.nexusmods.com/darksiders2deathinitiveedition/mods/73).
The reference checkout was upstream commit
`8012fe032ec5cf07823a4f2e63849b916f7d245d` (2026-12-24).

Darkstractor is MIT-licensed. These ports are native Rust; the Python program
is not bundled or required at runtime.

## Ported

- **DDS preview** (`src/pack/dds.rs`): DXT1/DXT2/DXT3/DXT4/DXT5, ATI1/BC4,
  ATI2/BC5, uncompressed mask layouts, reduced-mip/subsampled previews,
  colour/opaque/alpha-only views and the DXT1 `DDPF_ALPHAPIXELS` rule.
- **Named OBPK member browser** (`src/pack/obp_table.rs`,
  `src/bin/ds2-modkit-gui/resources.rs`): member names/type IDs, the
  single-stream and chunk-per-member layouts, safe relative names, and
  collision-safe read-only extraction.
- **`.2` model geometry reader** (`src/map/modelmesh.rs`): static/skinned
  vertex streams, material ranges and UV extraction, adapted from
  Darkstractor `formats/model.py`.

The texture import/rebake/repack path is this modkit's own write pipeline,
not a Darkstractor feature. Darkstractor itself is read-only.

## License

```text
MIT License

Copyright (c) 2026 BOTProT800

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
