// Math constants and small helpers shared by every module.


public static const float PI = 3.14159265359;
public static const float TAU = 2.0 * PI;

/// Specular roughness maps to this mip of the equirect HDRI.
public static const float ENV_MAX_LOD = 8.0;

/// Normalize `v`, returning `fallback` when `v` is near zero.
public float3 safeNormalize(float3 v, float3 fallback) {
  float lenSq = dot(v, v);
  return lenSq > 1e-12 ? v * rsqrt(lenSq) : fallback;
}

/// Dominant-axis cube face index (0..5) for a direction, matching the fixed
/// face order the shadow pass renders the point atlas layers in.
public uint selectCubeFace(float3 dir) {
  float3 ad = abs(dir);
  if (ad.x >= ad.y && ad.x >= ad.z) {
    return dir.x > 0.0 ? 0u : 1u;
  } else if (ad.y >= ad.z) {
    return dir.y > 0.0 ? 2u : 3u;
  }
  return dir.z > 0.0 ? 4u : 5u;
}
