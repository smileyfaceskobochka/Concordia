import common;

struct FSInput {
  [[vk::location(0)]] float2 uv : TEXCOORD0;
};

[[vk::binding(0, 0)]]
ConstantBuffer<GlobalUBO> ubo;

[[vk::binding(0, 1)]]
Sampler2D<float4> sceneColor;

[[vk::binding(1, 1)]]
Sampler2D<float4> uiColor;

// The scene is tone mapped to a display-referred [0, 1] range, then expanded to
// the advertised HDR peak.  SDR UI white sits at the conventional 203 cd/m².
static const float HDR_PEAK_NITS = 1000.0;
static const float SDR_WHITE_NITS = 203.0;

// ACES filmic tone mapping (Narkowicz approximation).
float3 acesToneMap(float3 color) {
  const float a = 2.51;
  const float b = 0.03;
  const float c = 2.43;
  const float d = 0.59;
  const float e = 0.14;
  return clamp((color * (a * color + b)) / (color * (c * color + d) + e),
               0.0, 1.0);
}

// SMPTE ST 2084 (PQ) OETF.  Input is in cd/m² and the output is the normalised
// signal the HDR10 swapchain expects.
float3 pqEncode(float3 nits) {
  const float m1 = 2610.0 / 16384.0;
  const float m2 = (2523.0 / 4096.0) * 128.0;
  const float c1 = 3424.0 / 4096.0;
  const float c2 = (2413.0 / 4096.0) * 32.0;
  const float c3 = (2392.0 / 4096.0) * 32.0;

  float3 y = pow(max(nits / 10000.0, 0.0), float3(m1, m1, m1));
  return pow((c1 + c2 * y) / (1.0 + c3 * y), float3(m2, m2, m2));
}

[shader("fragment")]
float4 main(FSInput input) : SV_Target {
  float3 scene = max(sceneColor.Sample(input.uv).rgb, float3(0.0, 0.0, 0.0));
  // The UI target stores premultiplied linear colour in an sRGB texture.
  float4 ui = uiColor.Sample(input.uv);

  float3 mapped = acesToneMap(scene * max(ubo.exposure, 0.0));

  float3 color;
  if (ubo.outputMode > 0.5) {
    float3 nits = ui.rgb * SDR_WHITE_NITS +
                  mapped * HDR_PEAK_NITS * (1.0 - ui.a);
    color = pqEncode(nits);
  } else {
    // The sRGB swapchain lets the hardware encode the linear result.
    color = ui.rgb + mapped * (1.0 - ui.a);
  }

  return float4(color, 1.0);
}
