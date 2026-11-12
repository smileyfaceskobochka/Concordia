// Shared layouts and math utilities for the Slang shaders.
//
// `slangc` is invoked with `-matrix-layout-column-major`, which matches the
// `Mat4::to_cols_array_2d()` uploads in `nucleus`.

module common;

public static const float PI = 3.14159265359;
public static const float ENV_MAX_LOD = 8.0;

public struct GlobalUBO {
  public float4 viewPos;
  public float4x4 view;
  public float4x4 proj;
  public float exposure;
  public float gamma;
  /// 0 = linear output for an sRGB swapchain, 1 = PQ (ST 2084) output.
  public float outputMode;
  public float iblScale;   // scales the specular image-based lighting
  public float4 irradianceSH[9];
  /// Valid entries in the light storage buffer (binding 5).
  public uint lightCount;
  public uint3 pad_;
};

/// One entry of the light storage buffer.  Mirrors `LightGpu` in `nucleus`.
/// Direction and spot lights aim along their node's local `-Z`.
public struct GpuLight {
  /// xyz = world position (point/spot), w = intensity.
  public float4 positionIntensity;
  /// xyz = direction the light shines toward, w = kind.
  public float4 directionType;
  /// rgb = colour, a = distance cutoff (0 = none).
  public float4 colorRange;
  /// x = cos(inner cone), y = cos(outer cone), z = shadow index (-1 none).
  public float4 params;
};

public static const uint LIGHT_KIND_DIRECTIONAL = 0;
public static const uint LIGHT_KIND_POINT = 1;
public static const uint LIGHT_KIND_SPOT = 2;

public struct PushConstants {
  public float4x4 model;
  public float4 baseColor;
  public float4 surface;   // roughness, metallic, transmission, normal scale
  public float4 options;   // alpha cutoff, mask enabled, clearcoat, clearcoat roughness
  public float4 emissive;  // emissiveFactor.rgb, emissive strength
};

/// Normalize `v`, returning `fallback` when `v` is near zero.
public float3 safeNormalize(float3 v, float3 fallback) {
  float lenSq = dot(v, v);
  return lenSq > 1e-12 ? v * rsqrt(lenSq) : fallback;
}

/// Equirectangular lookup matching `memoria::Environment`.
public float2 equirectUV(float3 direction) {
  float3 d = safeNormalize(direction, float3(0.0, 0.0, 1.0));
  return float2(atan2(d.z, d.x) * (0.5 / PI) + 0.5,
                min(acos(clamp(d.y, -1.0, 1.0)) / PI, 0.999999));
}
