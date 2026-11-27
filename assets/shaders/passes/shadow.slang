// Depth-only shadow pass.  One entry file, two stages: the vertex stage
// transforms by the per-face/per-cascade light matrix pushed as a single
// `lightVP * model` product; the fragment stage writes the depth value the
// sampling side compares against.
//
// Point and spot layers (`flags.x > 0`) store the NORMALIZED RAY DISTANCE
// `dist / far` instead of ndc z.  Perspective ndc depth compresses distance
// quadratically (`z ~ 1 - c/d`), so any fixed window-depth bias translates
// into a world-space slack that grows with distance squared and detaches
// shadow boundaries from their casters; with linear distance the lookup
// bias stays in world units and the boundaries stay glued to the geometry.
// The distance is reconstructed exactly per fragment from the interpolated
// view-space position, which the vertex stage recovers from the clip
// position alone (`clip.xy / projection scale`, `clip.w = -view z`) — every
// clip component is projective-affine, so varying interpolation is exact
// even across the huge triangles a wall projects to.
//
// Directional cascades (`flags.x == 0`) are orthographic — ndc depth is
// already linear in view depth — and keep the rasterizer depth.

import core.types;

struct ShadowVSInput {
  [[vk::location(0)]] float3 position : POSITION;
};

struct ShadowVSOutput {
  float4 position : SV_Position;
  /// View-space position in the light's basis; its length is the ray
  /// distance from the light origin.
  [[vk::location(0)]] float3 viewPos : VIEWPOS;
};

struct ShadowFSInput {
  float4 position : SV_Position;
  [[vk::location(0)]] float3 viewPos : VIEWPOS;
};

[[vk::push_constant]]
ConstantBuffer<ShadowPush> spc;

[shader("vertex")]
ShadowVSOutput main(ShadowVSInput input) {
  ShadowVSOutput output;
  float4 clip = mul(spc.lightVP, float4(input.position, 1.0));
  output.position = clip;
  // The perspective projections used here scale view-space xy by
  // `flags.y` / `flags.z` (1.0 for the 90-degree cube faces) and have a
  // `(0, 0, -1, 0)` w row, so the view-space position is recoverable from
  // the clip position.  (Directional cascades push 0 there; the value is
  // unused by the fragment stage in that mode.)
  output.viewPos = float3(clip.x / spc.flags.y, clip.y / spc.flags.z, -clip.w);
  return output;
}

[shader("fragment")]
void FSMain(ShadowFSInput input, out float depth : SV_Depth) {
  // Point/spot layer: store normalized ray distance.  Directional cascade:
  // pass the rasterizer's ndc depth through unchanged.
  depth = spc.flags.x > 0.0
    ? length(input.viewPos) / spc.flags.x
    : input.position.z;
}
