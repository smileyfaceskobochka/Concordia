// Colour space and tone-mapping curves.  All inputs are linear scene
// radiance; the composite pass is the only consumer today.


/// Peak luminance advertised to the display / compositor, in cd/m².  Must
/// match `machina::HDR_PEAK_NITS`.
public static const float HDR_PEAK_NITS = 1000.0;
/// SDR UI white in the HDR composition, per ITU-R BT.2408.
public static const float SDR_WHITE_NITS = 203.0;

/// ACES filmic tone mapping (Narkowicz approximation).
public float3 acesToneMap(float3 color) {
  const float a = 2.51;
  const float b = 0.03;
  const float c = 2.43;
  const float d = 0.59;
  const float e = 0.14;
  return clamp((color * (a * color + b)) / (color * (c * color + d) + e),
               0.0, 1.0);
}

/// SMPTE ST 2084 (PQ) OETF.  Input in cd/m², output the normalised signal
/// the HDR10 swapchain expects.
public float3 pqEncode(float3 nits) {
  const float m1 = 2610.0 / 16384.0;
  const float m2 = (2523.0 / 4096.0) * 128.0;
  const float c1 = 3424.0 / 4096.0;
  const float c2 = (2413.0 / 4096.0) * 32.0;
  const float c3 = (2392.0 / 4096.0) * 32.0;

  float3 y = pow(max(nits / 10000.0, 0.0), float3(m1, m1, m1));
  return pow((c1 + c2 * y) / (1.0 + c3 * y), float3(m2, m2, m2));
}
