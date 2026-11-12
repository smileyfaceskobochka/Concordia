import common;

struct FSInput {
  [[vk::location(0)]] float3 fragTexCoord : TEXCOORD0;
};

struct FSOutput {
  [[vk::location(0)]] float4 color : SV_Target;
};

[[vk::binding(0, 0)]]
ConstantBuffer<GlobalUBO> ubo;

[[vk::binding(1, 0)]]
Sampler2D<float4> skybox;

[[vk::push_constant]]
ConstantBuffer<PushConstants> pc;

// ACES filmic tone mapping now lives in the composite pass, so the skybox
// writes linear radiance into the HDR scene target.
[shader("fragment")]
FSOutput main(FSInput input) {
  FSOutput output;

  // Explicit level 0: implicit derivatives explode at the equirect seam and
  // would select a blurry mip along the vertical wrap.
  float3 color = skybox.SampleLevel(equirectUV(input.fragTexCoord), 0.0).rgb;

  output.color = float4(color, 1.0);

  return output;
}
