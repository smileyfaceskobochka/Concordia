// Shadow lookups for the three light kinds.
//
// All shadow atlases are depth images rendered with Vulkan-convention light
// projections.  Every lookup projects the fragment with the SAME light
// matrix the shadow pass rasterised — stored in the frame UBO
// (`dirShadowMat`, `spotShadowMat`, `pointShadowVP`) — so uv and depth match
// the stored map by construction.  Fragments outside a lookup's frustum are
// treated as lit (z outside [0, 1] means the cascade/face does not cover
// them).  Every kind runs the same PCSS pipeline — blocker search, then a
// per-pixel-dithered variable-radius Poisson PCF — with the light's
// scene-authored angular size driving the penumbra; no comparison samplers
// and no hardware cube sampling are involved anywhere.
//
// Depth semantics per atlas: directional cascades are orthographic and
// store ndc z (linear in view depth).  Point and spot atlases are
// perspective and store the normalized ray distance `dist / far`, written
// by the shadow pass through `SV_Depth` — see `passes/shadow.slang`.  Their
// lookups therefore compare world distances with a world-unit slope-scaled
// bias (`distanceBias`), which keeps shadow boundaries glued to the
// casters; a fixed window-depth bias would shrink or detach them as
// distance grows, because ndc depth compresses distance quadratically.


import core.frame;
import core.math;
import core.types;

/// 16-tap Poisson disk, unit radius (Dammertz's set).
static const float2 POISSON[16] = {
  float2(-0.326, -0.406), float2(-0.840, -0.074), float2(-0.358, 0.458),
  float2(-0.607, -0.654), float2(-0.164, 0.796),  float2(-0.498, 0.030),
  float2(0.098, 0.547),   float2(0.376, 0.713),   float2(0.722, 0.310),
  float2(0.631, -0.239),  float2(0.082, -0.524),  float2(0.232, -0.276),
  float2(0.452, -0.594),  float2(0.895, -0.106),  float2(-0.088, -0.800),
  float2(0.328, 0.108),
};

/// Interleaved gradient noise (Jimenez), a cheap per-pixel dither in [0, 1).
float interleavedGradientNoise(float2 pixel) {
  return frac(52.9829189 * frac(dot(pixel, float2(0.06711056, 0.00583715))));
}

/// Light-view near plane shared by every cascade — mirrors
/// `shadows::CASCADE_NEAR` on the CPU side.
static const float CASCADE_NEAR = 0.1;
/// Hard cap on the PCSS kernel radius in texels.  Wide penumbrae in the
/// near cascades (tiny texels) would need hundreds of taps to resolve; the
/// cap bounds the kernel and the residual noise is dithered per pixel.
/// Proper fix for very wide penumbrae: temporal visibility accumulation.
/// Kernel radius cap in shadow-map texels.  Bounds the variable PCF radius:
/// beyond ~64 texels even 32 taps are too sparse to represent the disk, so
/// the penumbra saturates here.  64 keeps the Cornell box's ~20° ceiling
/// emitter — whose penumbrae run ~50 texels at room scale — out of the cap.
static const float MAX_KERNEL_TEXELS = 64.0;
/// Blocker-search extent cap in texels (the search sweeps the max filter
/// area; farther taps cannot occlude the receiver meaningfully).
static const float MAX_SEARCH_TEXELS = 48.0;
/// Blocker-search taps (the full disk — a sparse 8-tap estimate flips the
/// penumbra radius wildly between frames at wide filter radii, and the
/// temporal blend can't smooth that much variance).
static const int BLOCKER_TAPS = 16;

/// Cascaded shadow map lookup with PCSS for the scene's first
/// shadow-casting directional light.  The cascade is selected by the
/// fragment's positive view depth against the scene-authored split
/// fractions; the penumbra comes from a blocker search over the cascade
/// map, scaled by the scene-authored light angular size:
///
///   1. Search a small neighborhood at the max filter radius for occluders
///      (depth < receiver).  None → fully lit.
///   2. Average blocker depth → occluder distance from the light.  The
///      penumbra radius the occluder casts on the receiver grows linearly
///      with receiver-occluder distance (similar triangles with an angular
///      light size): `tan(angle/2) * (dReceiver - dBlocker)`.
///   3. Filter with a per-pixel-dithered Poisson disk of that radius —
///      contact-hardened near the occluder, soft away from it.  Umbra is
///      where every filtered tap is blocked.
///
/// This is the raw per-frame estimate (noisy); `sampleCSMShadow` accumulates
/// it temporally.
float csmPCSSRaw(float3 fragPos, float3 geomN, float NdotL, float2 pixel) {
  float4 viewPos = mul(ubo.view, float4(fragPos, 1.0));
  float viewDepth = max(-viewPos.z, 0.0);

  uint cascade = CASCADE_COUNT - 1;
  [unroll]
  for (uint i = 0u; i < CASCADE_COUNT - 1u; ++i) {
    if (viewDepth <= ubo.cascadeSplits[i]) {
      cascade = i;
      break;
    }
  }

  float3 biasedPos = fragPos + geomN * (0.015 * (1.0 - NdotL) + 0.005) * float(cascade + 1u);
  float4 lightPos = mul(ubo.dirShadowMat[cascade], float4(biasedPos, 1.0));
  if (lightPos.w <= 0.0) {
    return 1.0;
  }
  float3 ndc = lightPos.xyz / lightPos.w;
  if (abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0 || ndc.z < 0.0 || ndc.z > 1.0) {
    return 1.0;
  }
  float depthRef = ndc.z;
  float2 uv = ndcToShadowUV(ndc.xy);
  float texel = ubo.shadowTexel.x;
  float bias = shadowBias(NdotL, texel);
  float texelWorld = ubo.cascadeTexelWorld[cascade];
  float depthRange = ubo.cascadeFar[cascade] - CASCADE_NEAR;

  // Cascades store ndc z: world depth = CASCADE_NEAR + stored * depthRange.
  return pcssFilter(
      dirShadowMap, float3(uv, float(cascade)), depthRef, bias, texel,
      texelWorld, ubo.sunPCSS.x, ubo.sunPCSS.y, pixel, CASCADE_NEAR,
      depthRange);
}

/// Slope-scaled depth bias in window-depth units.
float shadowBias(float NdotL, float texel) {
  return max(3.0 * (1.0 - NdotL), 1.0) * texel * 2.0 + 0.0005;
}

/// World-space bias for the linear-distance point/spot comparison: the
/// per-texel world footprint of the shadow face at the fragment's distance
/// (a face with half-fov tangent `faceTan` spans `2 * faceTan * dist` at
/// distance `dist`), scaled by the slope of the distance field along the
/// surface — `sqrt(1 - NdotL^2)` — plus a small quarter-texel constant.
/// The slope term covers the interpolated depth variation across the
/// bilinear footprint; the constant only pads rounding.  Keeping the
/// constant small matters: every texel of bias detaches the shadow from
/// its caster's contact line by that texel's world size, which reads as a
/// lit gap in zero-ambient scenes like the Cornell box.
float distanceBias(float dist, float faceTan, float NdotL, float texel) {
  float slope = sqrt(max(1.0 - NdotL * NdotL, 0.0));
  return 2.0 * faceTan * dist * texel * (0.25 + 1.5 * slope);
}

/// Convert light-space NDC xy in [-1, 1] to texture UV in [0, 1].
/// When the projection does not flip Y (`proj.y_axis.y > 0`), Vulkan's
/// viewport maps `ndc.y = -1` to row 0 (`v = 0`) and `ndc.y = +1` to `v = 1`,
/// which is `ndc.xy * 0.5 + 0.5`.
float2 ndcToShadowUV(float2 ndc) {
  return ndc * 0.5 + 0.5;
}

/// Dithered rotation angle shared by the blocker search and the PCF disk:
/// per-pixel interleaved gradient noise rotated by a golden-ratio offset
/// every frame, so successive frames sample different disk orientations and
/// the temporal accumulation averages both the filter noise and the
/// blocker-radius quantization into smooth gradients.
float2 ditherRotation(float2 pixel) {
  float angle =
      frac(interleavedGradientNoise(pixel) + ubo.sunPCSS.z * 0.61803399)
      * 6.2831853;
  return float2(sin(angle), cos(angle));
}

/// 45° rotation of a dither direction: the second tap sweep's rotation,
/// offset enough that its 16 positions interleave the first sweep's
/// without repeating any.
float2 halfRotation(float2 sc) {
  float2 side = float2(sc.y, -sc.x);
  return float2(side.x - side.y, side.x + side.y) * 0.70710678;
}

/// 90° rotation of a dither direction: the third tap sweep's rotation.
float2 quarterRotation(float2 sc) {
  return float2(sc.y, -sc.x);
}

/// Blocker search + variable-radius PCF shared by every light kind.
///
/// `uvw` selects the map and layer (array layer in z), `storedRecv` the
/// receiver's stored depth, `bias` the comparison bias, `texel` one texel
/// in UV, `texelWorld` the world size of one texel at the receiver, and
/// `blockWorld(a, b)` the stored→world-depth affine remap (`world =
/// a + stored·b`): cascades store ndc z (`a = CASCADE_NEAR`, `b = far −
/// near`), point/spot store normalized ray distance (`a = 0`, `b = far`).
/// Returns the per-frame noisy visibility.
float pcssFilter(
    Sampler2DArray<float> map, float3 uvw, float storedRecv, float bias,
    float texel, float texelWorld, float angularSize, float penumbraMax,
    float2 pixel, float blockWorldA, float blockWorldB) {
  // --- 1. Blocker search over the max filter radius ---
  float searchTexels = clamp(penumbraMax / texelWorld, 1.0, MAX_SEARCH_TEXELS);
  float2 sc = ditherRotation(pixel);
  float blockerSum = 0.0;
  int blockers = 0;
  // Wide searches spread 16 taps far apart; extra half-rotated sweeps (32
  // or 48 positions total) keep the blocker-depth estimate from flapping
  // between frames as single taps land on/off the occluder.
  int sweeps = 1;
  if (searchTexels > 40.0) { sweeps = 3; }
  else if (searchTexels > 24.0) { sweeps = 2; }
  float2 sweepRot[3] = {sc, quarterRotation(sc), halfRotation(sc)};
  [unroll]
  for (int k = 0; k < 3; ++k) {
    if (k >= sweeps) { break; }
    float2 rot = sweepRot[k];
    [unroll]
    for (int i = 0; i < BLOCKER_TAPS; ++i) {
      float2 p = POISSON[i];
      float2 rotated = float2(p.x * rot.y - p.y * rot.x, p.x * rot.x + p.y * rot.y);
      float3 tap = float3(uvw.xy + rotated * searchTexels * texel, uvw.z);
      float stored = map.SampleLevel(tap, 0.0);
      if (stored < storedRecv - bias) {
        blockerSum += stored;
        blockers++;
      }
    }
  }
  if (blockers == 0) {
    return 1.0;
  }

  // --- 2. Penumbra radius from the average blocker depth ---
  float blocker = blockerSum / float(blockers);
  float recvWorld = blockWorldA + storedRecv * blockWorldB;
  float blockerWorld = blockWorldA + blocker * blockWorldB;
  float penumbraTexels =
      tan(angularSize * 0.5) * (recvWorld - blockerWorld) / texelWorld;
  float radius = clamp(penumbraTexels, 1.0, MAX_KERNEL_TEXELS);

  // --- 3. Variable-radius PCF over the dithered Poisson disk ---
  // Same sweep trick as the search: past ~24 texels of radius the 16-tap
  // disk under-samples (tap spacing > the dark core), lifting the umbra
  // and shimmering; wider kernels interleave extra half-rotated sweeps.
  int taps = 16;
  if (radius > 40.0) { taps = 48; }
  else if (radius > 24.0) { taps = 32; }
  float lit = 0.0;
  [unroll]
  for (int k = 0; k < 3; ++k) {
    if (k >= taps / 16) { break; }
    float2 rot = sweepRot[k];
    [unroll]
    for (int i = 0; i < 16; ++i) {
      float2 p = POISSON[i];
      float2 disk = float2(p.x * rot.y - p.y * rot.x, p.x * rot.x + p.y * rot.y);
      float3 tap = float3(uvw.xy + disk * radius * texel, uvw.z);
      float stored = map.SampleLevel(tap, 0.0);
      lit += (storedRecv - bias <= stored) ? 1.0 : 0.0;
    }
  }
  return lit / float(taps);
}

/// Spot PCSS: one perspective face per shadowed spot light; depths are
/// normalized ray distances `dist / far`, so receiver/blocker world
/// distances come straight from the stored values and one texel spans
/// `2 * faceTan * dist / resolution` at the receiver.  The face half-fov
/// tangent `faceTan` is `sqrt(1/cosOuter² − 1)` for the outer cone.
float spotPCSSRaw(
    float3 lightPos, float3 fragPos, float3 geomN, float NdotL,
    float shadowFar, float faceTan, uint slot, float2 pixel) {
  float3 delta = fragPos - lightPos;
  float dist = length(delta);
  if (dist * dist < 1e-8) {
    return 1.0;
  }

  float4 lightPosH = mul(ubo.spotShadowMat[slot], float4(fragPos, 1.0));
  if (lightPosH.w <= 0.0) {
    return 1.0;
  }
  float3 ndc = lightPosH.xyz / lightPosH.w;
  if (abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0 || ndc.z < 0.0 || ndc.z > 1.0) {
    return 1.0;
  }
  float2 uv = ndcToShadowUV(ndc.xy);
  float texel = ubo.shadowTexel.y;
  float far = max(shadowFar, 1e-4);
  float bias = distanceBias(dist, faceTan, NdotL, texel) / far;
  // One face spans `2 * faceTan * dist` world units at ray distance dist.
  float texelWorld = 2.0 * faceTan * dist * texel;
  return pcssFilter(
      spotShadowMap, float3(uv, float(slot)), dist / far, bias, texel,
      texelWorld, ubo.spotPCSS[slot].x, ubo.spotPCSS[slot].y, pixel, 0.0,
      far);
}

/// Point PCSS: cube atlas, one of six 90° faces per shadowed point light
/// (`layer = slot * 6 + face`); depths are normalized ray distances and a
/// face spans `2 * dist` world units, so `faceTan = 1`.
float pointPCSSRaw(
    float3 lightPos, float3 fragPos, float3 geomN, float NdotL,
    float shadowFar, uint slot, float2 pixel) {
  float3 delta = fragPos - lightPos;
  float dist = length(delta);
  if (dist * dist < 1e-8) {
    return 1.0;
  }

  uint face = selectCubeFace(delta / dist);
  uint layer = slot * 6u + face;

  float4 clip = mul(ubo.pointShadowVP[layer], float4(fragPos, 1.0));
  if (clip.w <= 0.0) {
    return 1.0;
  }
  float3 ndc = clip.xyz / clip.w;
  if (abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0 || ndc.z < 0.0 || ndc.z > 1.0) {
    return 1.0;
  }
  float2 uv = ndcToShadowUV(ndc.xy);
  float texel = ubo.shadowTexel.z;
  float far = max(shadowFar, 1e-4);
  float bias = distanceBias(dist, 1.0, NdotL, texel) / far;
  float texelWorld = 2.0 * dist * texel;
  return pcssFilter(
      pointShadowMap, float3(uv, float(layer)), dist / far, bias, texel,
      texelWorld, ubo.pointPCSS[slot].x, ubo.pointPCSS[slot].y, pixel, 0.0,
      far);
}

/// Temporal shadow lookup: the raw PCSS estimate above is reprojected into
/// the previous frame's shadow-visibility history and blended into it.
///
/// Every frame computes a single noisy, dithered PCSS sample per pixel; the
/// disk dither rotates per frame (golden-ratio offset over `sunPCSS.z`), so
/// the noise decorrelates between frames and the blend averages it away.
/// The history lives in an array of single-channel attachments written by
/// the forward pass (MRT) and rotated across frames by the CPU — one layer
/// per shadowed light (0 = CSM, 1.. = spots, then points), so each light
/// accumulates its own term.
///
/// The blend is gated by a depth rejection: the fragment is reprojected with
/// the previous frame's camera and compared against that frame's depth
/// copy.  A mismatch (geometry moved, new surface, screen border) means the
/// stored visibility is meaningless, so the raw estimate is used directly
/// until the history re-converges.
///
/// `blend = 0.15` ≈ a 7-frame exponential window: soft enough to kill the
/// dither noise, fast enough to track moving light/geometry.
float temporalVis(uint layer, float raw, float3 fragPos, float2 pixel) {
  float4 prevClip = mul(ubo.prevViewProj, float4(fragPos, 1.0));
  if (prevClip.w <= 0.0) {
    return raw;
  }
  float3 prevNdc = prevClip.xyz / prevClip.w;
  float2 prevUV = prevNdc.xy * 0.5 + 0.5;
  if (prevUV.x < 0.0 || prevUV.x > 1.0 || prevUV.y < 0.0 || prevUV.y > 1.0
      || prevNdc.z < 0.0 || prevNdc.z > 1.0) {
    return raw;
  }
  // Snap to the history texel grid: linear-filtering the depth/history
  // across a depth edge blends two surfaces' values and lets mismatched
  // history slip through the rejection — the ghost trails at silhouette
  // corners.  One texel is one surface; test and sample it exactly.
  float2 snapped = (floor(prevUV / ubo.historyTexel.xy) + 0.5) * ubo.historyTexel.xy;
  float prevDepth = shadowPrevDepth.SampleLevel(snapped, 0.0);
  // Same-surface reprojections match to interpolation precision; anything
  // further off is different geometry (moving objects, replaced surfaces).
  if (abs(prevDepth - prevNdc.z) > 0.002) {
    return raw;
  }
  float prevVis = shadowHistory.SampleLevel(float3(snapped, layer), 0.0);
  // A "fully lit" raw estimate still flows through the blend: hard-resetting
  // the history to 1.0 makes the blocker search's occasional miss flip the
  // pixel between shadowed and lit every frame (doubled edges at contact
  // corners).  Recovery toward lit is faster than darkening so lit pixels
  // and search misses clean up quickly without re-introducing the flip.
  float blend = raw > prevVis ? 0.35 : 0.15;
  return lerp(prevVis, raw, blend);
}

public float sampleCSMShadow(
    float3 fragPos, float3 geomN, float NdotL, float2 pixel) {
  return temporalVis(0, csmPCSSRaw(fragPos, geomN, NdotL, pixel),
                     fragPos, pixel);
}

/// Spot-light lookup: one 2D-array layer per shadowed spot light.
///
/// Spot layers store the normalized ray distance `dist / far` (the shadow
/// pass writes it through `SV_Depth`), so the comparison happens in world
/// units and the bias — one texel footprint plus slope slack — stays
/// distance-invariant.  `shadowFar` is the light's `params.w` (the far the
/// spot atlas was rasterized with), `faceTan` the spot frustum's half-fov
/// tangent (`sqrt(1/cosOuter^2 - 1)`).
public float sampleSpotShadow(
    float3 lightPos, float3 fragPos, float3 geomN, float NdotL,
    float shadowFar, float faceTan, uint slot, float2 pixel) {
  return temporalVis(
      1u + slot,
      spotPCSSRaw(lightPos, fragPos, geomN, NdotL, shadowFar, faceTan, slot,
                  pixel),
      fragPos, pixel);
}

/// Point-light lookup over the 2D-array atlas (six layers per slot).
///
/// The face is selected by dominant axis — the same fixed order `nucleus`
/// renders the six faces in — and the fragment is then projected with
/// `pointShadowVP[slot * 6 + face]`, the exact matrix that face was
/// rasterised with.  Point layers store the normalized ray distance
/// `dist / far` (written through `SV_Depth`), so the comparison happens in
/// world units and shadow boundaries stay glued to the casters regardless
/// of distance.  `shadowFar` is the light's `params.w` (the far the atlas
/// was rasterized with); the 90-degree cube faces have `faceTan == 1`.
public float samplePointShadow(
    float3 lightPos, float3 fragPos, float3 geomN, float NdotL,
    float shadowFar, uint slot, float2 pixel) {
  return temporalVis(
      1u + SPOT_SHADOW_COUNT + slot,
      pointPCSSRaw(lightPos, fragPos, geomN, NdotL, shadowFar, slot, pixel),
      fragPos, pixel);
}
