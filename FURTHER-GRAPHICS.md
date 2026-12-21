# Further Graphics Optimization Ideas

Ideas for pushing MTK's renderer beyond 60 FPS (120–144 Hz, heavier scenes, or lower-power integrated GPUs) when needed.

## 1. SVG / Icon Texture Atlas
- **Where**: `crates/mtk/src/windowing/renderer/mod.rs` (`DrawBatch::SvgTexture`, `svg_textures`), `crates/mtk/src/windowing/renderer/shaders/texture.wgsl`
- **Problem**: Each distinct SVG/icon currently emits its own `DrawBatch::SvgTexture` with its own texture bind group and immediate data, driving a large share of `batches` (`30–100`) and CPU `encode` / `submit` time.
- **Idea**: Pack small rasterized SVGs (and optionally small thumbnails) into a shared texture atlas (similar to `Atlas` for text glyphs) and draw them in a single instanced batch instead of one draw call per icon.

## 2. Batched `ContentBlur` Passes
- **Where**: `crates/mtk/src/windowing/renderer/content_blur.rs`, `crates/mtk/src/windowing/renderer/shaders/gaussian.wgsl`, `crates/mtk/src/windowing/renderer/mod.rs` (`encode_blur_groups`)
- **Problem**: Each dirty blur group runs 3 separate render passes (`Content Blur Group Pass` -> `blur x` -> `blur y`), so `N` simultaneous dirty blur groups (e.g., 12–18 lyric lines during an animation) produce `3N` passes and `between passes` GPU barriers.
- **Idea**: Pack dirty blur groups into a shared `scratch`, `tmp`, and `out` atlas with per-group scissor/valid bounds (`src_valid` in `gaussian.wgsl`), collapsing `3N` render passes into 3 batched passes total (draw all dirty groups -> horizontal blur all -> vertical blur all).

## 3. Shadow Halo Fast Paths in `texture.wgsl` & `solid.wgsl`
- **Where**: `crates/mtk/src/windowing/renderer/shaders/texture.wgsl`, `crates/mtk/src/windowing/renderer/shaders/solid.wgsl`
- **Problem**:
  - In `texture.wgsl`, pixels in the outer drop-shadow halo (`1.5 * blur_radius` outside the quad) still execute `textureSample` and color/alpha math before masking the sampled color to `0.0`.
  - Both shaders evaluate the 4-tap `blurredBox` `erf2` integral for every pixel in the outer shadow halo.
- **Idea**:
  - In `texture.wgsl`, skip `textureSample` (or branch cleanly where uniform control flow allows, or split shadow-only border/halo geometry) when `raw_uv` is outside `[0, 1]`.
  - Consider precomputed 1D/2D shadow LUTs or 9-slice shadow quads for large static `box_shadow`s (e.g., `blur >= 24px`).

## 4. Opaque Front-to-Back / Early-Z Occlusion Culling
- **Where**: `crates/mtk/src/windowing/renderer/mod.rs`, `crates/mtk/src/windowing/renderer/pipelines.rs`, `crates/mtk/src/windowing/renderer/shaders/solid.wgsl`
- **Problem**: All quads are currently drawn back-to-front with alpha blending, resulting in `~3x` window overdraw on typical tiled UIs (`quads 11–30 (3.0x–4.1x window)`), burning memory bandwidth on integrated GPUs.
- **Idea**:
  - Either cull fully occluded opaque quads on the CPU during `prepare_commands`, or add a depth attachment to the main pass so fully opaque, rounded-corner-free (or interior-only) quads write depth front-to-back before translucent/anti-aliased edge draws.
