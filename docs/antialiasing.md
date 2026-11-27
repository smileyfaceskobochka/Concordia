# Antialiasing

## Current: FXAA

The fullscreen composite runs a conservative FXAA pass in `assets/shaders/passes/tonemap.slang`. It samples the HDR scene, applies exposure and ACES to a five-tap luminance cross, and exits early unless local contrast exceeds both an absolute and a relative threshold. Accepted edges get two additional color taps across the estimated edge normal; the blend is capped at 35%. SDR sRGB or HDR10 PQ encoding happens after filtering.

This placement keeps the algorithm in display-referred linear color, gives it access to the resolved scene image without another render target, and keeps egui crisp because the UI is composited afterward. FXAA is disabled by default because it trades sharpness and extra texture reads for edge smoothing. Set `CONCORDIA_FXAA=1` to enable it. When enabled, most pixels take five scene samples; only high-contrast edge pixels take seven. The higher thresholds and blend cap trade some antialiasing strength for sharper detail. FXAA remains a post-process: it does not increase sample coverage for subpixel geometry.

Rebuild and verify the embedded shader with:

```sh
cargo run -p xtask -- shaders
cargo run -p xtask -- shaders --check
```

## Next: TAA

Temporal antialiasing should be added as a separate scene-color accumulation stage before FXAA, not by reusing the shadow visibility history. The scene currently has four rotated shadow-history slots and previous-depth copies for temporal PCSS, but no color history, camera jitter, or per-pixel motion vectors.

A first TAA implementation needs:

- A subpixel projection-jitter sequence (for example, an eight-sample Halton cycle) applied consistently to scene geometry and sky.
- Per-frame-slot color history resources with explicit layout transitions and resize invalidation.
- Reprojection from the current sample to the previous view, using motion vectors or current depth plus current/previous view-projection matrices.
- Disocclusion rejection using depth, followed by neighborhood clipping to prevent history ghosting at moving edges.
- A history weight that falls back toward the current frame at disocclusions and during camera cuts.
- A stable unjittered camera for controls, inspector data and shadow cascades; jitter should affect only the raster projection used for the scene color pass.

The existing shadow history is a useful synchronization example, but its N-2 slot cadence, visibility values and depth rejection are not a substitute for color history. Once TAA is stable, FXAA can remain as a light final edge pass or be made optional for platforms/scenes that prefer sharper output.

## Other Options

- **MSAA** improves geometric edge coverage but requires multisampled scene color/depth attachments and a resolve before post-processing. It does not antialias shader detail or deferred-like material edges.
- **SMAA** can preserve more sharpness than FXAA, at the cost of edge searches and area/search textures.
- **DLAA-style spatial reconstruction** would need a higher-quality reconstruction filter and should be evaluated separately from temporal accumulation.

These techniques are not currently implemented. FXAA is the initial raster post-process; the next quality step is a complete TAA path with correct motion and rejection rather than a blend-only temporal filter.
