// Sky / environment sampling.  The HDRI stays a native equirectangular
// texture; `equirectUV` is the shared direction → uv mapping that matches
// `memoria::Environment`'s upload orientation.


import core.frame;
import core.math;

// Equirectangular lookup for a world-space direction.
public float2 equirectUV(float3 direction) {
  float3 d = safeNormalize(direction, float3(0.0, 0.0, 1.0));
  float u = (abs(d.x) < 1e-8 && abs(d.z) < 1e-8)
                ? 0.5
                : (atan2(d.z, d.x) * (0.5 / PI) + 0.5);
  float v = min(acos(clamp(d.y, -1.0, 1.0)) / PI, 0.999999);
  return float2(u, v);
}

/// The HDRI radiance for a view direction.  Explicit level 0: implicit
/// derivatives explode at the equirect seam and would select a blurry mip
/// along the vertical wrap.
public float3 sampleSky(float3 direction) {
  return skybox.SampleLevel(equirectUV(direction), 0.0).rgb;
}
