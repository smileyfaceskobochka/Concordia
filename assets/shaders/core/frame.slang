// Per-frame data and the global resource bindings (descriptor set 0).
//
// `slangc` runs with `-matrix-layout-column-major`, matching the
// `Mat4::to_cols_array_2d()` uploads in `nucleus`.  Every pass that needs
// frame state imports this module; material pipelines additionally bind the
// bindless heap (set 1, see `core.bindless`).


import core.types;

public struct GlobalUBO {
  public float4 viewPos;
  public float4x4 view;
  public float4x4 proj;
  public float exposure;
  public float fxaaEnabled;
  /// 0 = linear output for an sRGB swapchain, 1 = PQ (ST 2084) output.
  public float outputMode;
  public float iblScale;   // scales the specular image-based lighting
  public float4 irradianceSH[9];
  /// Valid entries in the light storage buffer (binding 5).
  public uint lightCount;
  public uint3 pad_;
  /// Positive view-space depth of each CSM cascade's far bound.
  public float4 cascadeSplits;
  /// World → light clip space per cascade of the CSM directional.
  public float4x4 dirShadowMat[CASCADE_COUNT];
  /// World → light clip space per shadowed spot light.
  public float4x4 spotShadowMat[SPOT_SHADOW_COUNT];
  /// Per-face world → light clip space for point shadows, layer
  /// `slot * 6 + face`.  The shadow pass rasterises with these exact
  /// matrices, so the fragment stage projects with the same matrix and
  /// compares directly — no analytic depth reconstruction, no manual uv
  /// mapping, no cube face conventions to get wrong.
  public float4x4 pointShadowVP[POINT_SHADOW_LAYERS];
  /// x/y/z = 1/shadow map resolution (dir/spot/point), w = shadow near.
  public float4 shadowTexel;
  /// World size of one cascade texel per cascade (PCSS penumbra scaling).
  public float4 cascadeTexelWorld;
  /// Light-view far plane per cascade (ndc z = 1; near = CASCADE_NEAR).
  public float4 cascadeFar;
  /// PCSS knobs for the directional light: x = light angular size
  /// (radians), y = max filter radius (world units), z = frame counter
  /// (rotates the temporal dither), w = unused.
  public float4 sunPCSS;
  /// PCSS knobs per shadowed spot slot: x = emitter angular size (radians),
  /// y = max penumbra radius (world units), z = frame counter (same dither
  /// rotation as `sunPCSS.z`), w = unused.
  public float4 spotPCSS[SPOT_SHADOW_COUNT];
  /// PCSS knobs per shadowed point slot (same layout as `spotPCSS`).
  public float4 pointPCSS[POINT_SHADOW_COUNT];
  /// Previous frame's world → clip matrix, for reprojecting the shadow
  /// history.  glam column-vector convention: clip = prevViewProj · world.
  public float4x4 prevViewProj;
  /// xy = 1/history resolution; snapping the reprojected UV to this grid
  /// keeps the depth test and history sample on one texel (one surface).
  public float4 historyTexel;
};

[[vk::binding(0, 0)]]
public ConstantBuffer<GlobalUBO> ubo;

/// Equirect HDRI (skybox display + all IBL sampling).
[[vk::binding(1, 0)]]
public Sampler2D<float4> skybox;

[[vk::binding(2, 0)]]
public Sampler2D<float4> irradianceMap;

[[vk::binding(3, 0)]]
public Sampler2D<float4> prefilterMap;

[[vk::binding(4, 0)]]
public Sampler2D<float4> brdfLUT;

/// All scene lights, one entry per light (see `core.types.GpuLight`).
[[vk::binding(5, 0)]]
public StructuredBuffer<GpuLight> lights;

// Shadow atlases: depth images rendered with Vulkan-convention projections
// (z_ndc in [0, 1]; the viewport maps NDC z straight to window depth).  The
// fragment stages project with the same light matrices and PCF-compare
// manually — no comparison samplers, no hardware cube sampling.
[[vk::binding(6, 0)]]
public Sampler2DArray<float> dirShadowMap;

[[vk::binding(7, 0)]]
public Sampler2DArray<float> pointShadowMap;

[[vk::binding(9, 0)]]
public Sampler2DArray<float> spotShadowMap;

// Temporal shadow accumulation (bindings 10/11): the previous visible frame's
// shadow-visibility history and its scene depth, for reprojecting and
// depth-rejecting the accumulated term.  The history is an array with one
// layer per shadowed light — layer 0 = CSM, 1..SPOT_SHADOW_COUNT = spot
// slots, the rest = point slots — so each light blends against its own
// term.  The CPU rotates which image is bound each frame (see
// `nucleus::renderer::ShadowTemporal`).
[[vk::binding(10, 0)]]
public Sampler2DArray<float> shadowHistory;

[[vk::binding(11, 0)]]
public Sampler2D<float> shadowPrevDepth;

/// Per-object material parameters.  Declared once here so every pass that
/// imports this module shares the single push-constant block.  The shadow
/// pass does not import this module (it pushes only its light matrix).
[[vk::push_constant]]
public ConstantBuffer<PushConstants> pc;
