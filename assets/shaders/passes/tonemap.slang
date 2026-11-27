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

float3 fxaa(float2 uv) {
  uint width;
  uint height;
  sceneColor.GetDimensions(width, height);
  float2 inverseSize = 1.0 / max(float2(width, height), float2(1.0, 1.0));

  float3 center = toneMappedScene(uv);
  float3 northwest = toneMappedScene(uv + inverseSize * float2(-1.0, -1.0));
  float3 northeast = toneMappedScene(uv + inverseSize * float2(1.0, -1.0));
  float3 southwest = toneMappedScene(uv + inverseSize * float2(-1.0, 1.0));
  float3 southeast = toneMappedScene(uv + inverseSize * float2(1.0, 1.0));

  float lumaCenter = luma(center);
  float lumaNorthwest = luma(northwest);
  float lumaNortheast = luma(northeast);
  float lumaSouthwest = luma(southwest);
  float lumaSoutheast = luma(southeast);
  float lumaMinimum = min(lumaCenter, min(min(lumaNorthwest, lumaNortheast),
                                           min(lumaSouthwest, lumaSoutheast)));
  float lumaMaximum = max(lumaCenter, max(max(lumaNorthwest, lumaNortheast),
                                           max(lumaSouthwest, lumaSoutheast)));

  if (lumaMaximum - lumaMinimum < max(0.0312, lumaMaximum * 0.125)) {
    return center;
  }

  float2 direction = float2(
      -((lumaNorthwest + lumaNortheast) - (lumaSouthwest + lumaSoutheast)),
       (lumaNorthwest + lumaSouthwest) - (lumaNortheast + lumaSoutheast));
  float directionReduce = max(
      (lumaNorthwest + lumaNortheast + lumaSouthwest + lumaSoutheast) * 0.03125,
      1.0 / 128.0);
  float directionScale = 1.0 /
      (min(abs(direction.x), abs(direction.y)) + directionReduce);
  direction = clamp(direction * directionScale, float2(-8.0, -8.0), float2(8.0, 8.0))
              * inverseSize;

  float3 candidateA = 0.5 * (
      toneMappedScene(uv + direction * (1.0 / 3.0 - 0.5)) +
      toneMappedScene(uv + direction * (2.0 / 3.0 - 0.5)));
  float3 candidateB = candidateA * 0.5 + 0.25 * (
      toneMappedScene(uv + direction * -0.5) +
      toneMappedScene(uv + direction * 0.5));
  float candidateLuma = luma(candidateB);

  return candidateLuma < lumaMinimum || candidateLuma > lumaMaximum
      ? candidateA
      : candidateB;
}

[shader("fragment")]
float4 FSMain(TFSInput input) : SV_Target {
  float3 mapped = fxaa(input.uv);

  float3 color = ubo.outputMode > 0.5 ? pqEncode(mapped * HDR_PEAK_NITS) : mapped;
  return float4(color, 1.0);
}
