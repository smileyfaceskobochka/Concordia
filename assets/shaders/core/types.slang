// Shared type layouts — every struct here is mirrored by a `#[repr(C)]`
// Rust struct (see `crates/nucleus/src/main.rs`).  No bindings, no entry
// points: this module only declares data layouts and capability constants.


/// Punctual light kinds (`GpuLight.directionType.w`).
public static const uint LIGHT_KIND_DIRECTIONAL = 0;
public static const uint LIGHT_KIND_POINT = 1;
public static const uint LIGHT_KIND_SPOT = 2;

// Capability limits only — every size, split and near/far parameter is
// authored by the scene (`.ron` environment block) and reaches the shaders
// through the frame UBO.
public static const uint CASCADE_COUNT = 4;
public static const uint POINT_SHADOW_COUNT = 2;
public static const uint SPOT_SHADOW_COUNT = 2;
public static const uint POINT_SHADOW_LAYERS = POINT_SHADOW_COUNT * 6;

/// One entry of the light storage buffer (64 bytes, four float4s).  Mirrors
/// `LightGpu` in `nucleus`.  Direction and spot lights aim along their node's
/// local `-Z`.
public struct GpuLight {
  /// xyz = world position (point/spot), w = intensity.
  public float4 positionIntensity;
  /// xyz = direction the light shines toward, w = kind.
  public float4 directionType;
  /// rgb = colour, a = distance cutoff (0 = none).
  public float4 colorRange;
  /// x = cos(inner cone), y = cos(outer cone), z = shadow slot (>= 0 uses
  /// the shadow atlas of this light's kind, < 0 no shadows), w = point-light
  /// shadow far plane in world units.
  public float4 params;
};

/// Per-object material parameters, pushed for every draw.  Mirrors
/// `PushConstants` in `nucleus` (160 bytes — `maxPushConstantsSize` is
/// checked against this at device creation).
public struct PushConstants {
  public float4x4 model;
  public float4 baseColor;
  public float4 surface;   // roughness, metallic, transmission, normal scale
  public float4 options;   // alpha cutoff, mask enabled, clearcoat, clearcoat roughness
  public float4 emissive;  // emissiveFactor.rgb, emissive strength
  /// Bindless texture heap indices: albedo, normal, metallic-roughness, ao.
  public float4 texIndices;
  /// Bindless heap index of the emissive texture.
  public float emissiveIndex;
  public float3 pad_;
};

/// Push constants of the depth-only shadow pipeline.  Mirrors `ShadowPush`
/// in `nucleus` (80 bytes).
public struct ShadowPush {
  /// light-space view-projection multiplied by the object's model matrix.
  public float4x4 lightVP;
  /// x = far plane (0 selects rasterizer depth for cascades), y/z = the
  /// projection's x/y view-space scale, w unused.
  public float4 flags;
};
