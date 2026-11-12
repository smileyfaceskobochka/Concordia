import common;

struct FSInput {
  [[vk::location(0)]] float3 fragColor : COLOR;
  [[vk::location(1)]] float2 fragTexCoord : TEXCOORD0;
  [[vk::location(2)]] float3 fragNormal : NORMAL;
  [[vk::location(3)]] float3 fragPos : TEXCOORD1;
  [[vk::location(4)]] float4 fragTangent : TANGENT;
};

[[vk::binding(0, 1)]]
Sampler2D<float4> texSampler;

[[vk::push_constant]]
ConstantBuffer<PushConstants> pc;

[shader("fragment")]
float4 main(FSInput input) : SV_Target {
  float4 sampleColor = texSampler.Sample(input.fragTexCoord) * pc.baseColor;
  sampleColor.rgb *= input.fragColor;

  if (pc.options.y > 0.5 && sampleColor.a < pc.options.x) {
    discard;
  }

  return float4(sampleColor.rgb * sampleColor.a, sampleColor.a);
}
