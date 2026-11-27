// Composite pass: exposure + ACES tone map of the HDR scene colour, encoded
// for the swapchain.  The UI is a separate blended pass (`ui_composite.slang`)
// that runs only when the overlay exists.  Pair with `fullscreen.slang`'s
// vertex stage.


import core.frame;
import core.color;

struct TFSInput {
  [[vk::location(0)]] float2 uv : TEXCOORD0;
};

[[vk::binding(0, 1)]]
Sampler2D<float4> sceneColor;

float3 toneMappedScene(float2 uv) {
  float3 scene = max(sceneColor.Sample(uv).rgb, float3(0.0, 0.0, 0.0));
  return acesToneMap(scene * max(ubo.exposure, 0.0));
}

float luma(float3 color) {
  return dot(color, float3(0.299, 0.587, 0.114));
}

float3 fxaa(float2 uv, float3 center) {
  uint width;
  uint height;
  sceneColor.GetDimensions(width, height);
  float2 inverseSize = 1.0 / max(float2(width, height), float2(1.0, 1.0));

  float lumaCenter = luma(center);
  float lumaNorth = luma(toneMappedScene(uv - float2(0.0, inverseSize.y)));
  float lumaSouth = luma(toneMappedScene(uv + float2(0.0, inverseSize.y)));
  float lumaWest = luma(toneMappedScene(uv - float2(inverseSize.x, 0.0)));
  float lumaEast = luma(toneMappedScene(uv + float2(inverseSize.x, 0.0)));
  float lumaMinimum = min(lumaCenter, min(min(lumaNorth, lumaSouth), min(lumaWest, lumaEast)));
  float lumaMaximum = max(lumaCenter, max(max(lumaNorth, lumaSouth), max(lumaWest, lumaEast)));
  float contrast = lumaMaximum - lumaMinimum;
  float threshold = max(0.06, lumaMaximum * 0.18);

  if (contrast <= threshold) {
    return center;
  }

  float2 edgeNormal = float2(lumaWest - lumaEast, lumaNorth - lumaSouth);
  float normalLengthSquared = dot(edgeNormal, edgeNormal);
  if (normalLengthSquared <= 1e-6) {
    return center;
  }

  float2 offset = edgeNormal * rsqrt(normalLengthSquared) * inverseSize * 0.5;
  float3 acrossEdge = 0.5 * (
      toneMappedScene(uv - offset) + toneMappedScene(uv + offset));
  float blend = min((contrast - threshold) / max(contrast, 1e-3), 0.35);
  return lerp(center, acrossEdge, blend);
}

[shader("fragment")]
float4 FSMain(TFSInput input) : SV_Target {
  float3 mapped = toneMappedScene(input.uv);
  if (ubo.fxaaEnabled > 0.5) {
    mapped = fxaa(input.uv, mapped);
  }

  float3 color = ubo.outputMode > 0.5 ? pqEncode(mapped * HDR_PEAK_NITS) : mapped;
  return float4(color, 1.0);
}
