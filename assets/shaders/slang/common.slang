// Shared layouts and math utilities for the Slang shaders.
//
// `slangc` is invoked with `-matrix-layout-column-major`, which matches the
// `Mat4::to_cols_array_2d()` uploads in `nucleus`.

module common;

public static const float PI = 3.14159265359;
public static const float ENV_MAX_LOD = 8.0;

public struct GlobalUBO {
  public float4 lightDir;
  public float4 viewPos;
  public float4 lightColor;
  public float4x4 view;
  public float4x4 proj;
  public float exposure;
  public float gamma;
  /// 0 = linear output for an sRGB swapchain, 1 = PQ (ST 2084) output.
  public float outputMode;
  public float iblScale;   // scales the specular image-based lighting
  public float4 irradianceSH[9];
  public float4 pointLightPosition;  // xyz = world position, w = intensity (0 disables)
  public float4 pointLightColor;     // rgb = colour
};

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
