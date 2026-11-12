import common;

struct VSInput {
  [[vk::location(0)]] float3 position : POSITION;
  [[vk::location(1)]] float3 color : COLOR;
  [[vk::location(2)]] float3 normal : NORMAL;
  [[vk::location(3)]] float2 uv : TEXCOORD0;
  [[vk::location(4)]] float4 tangent : TANGENT;
};

struct VSOutput {
  float4 position : SV_Position;
  [[vk::location(0)]] float3 fragTexCoord : TEXCOORD0;
};

[[vk::binding(0, 0)]]
ConstantBuffer<GlobalUBO> ubo;

[[vk::push_constant]]
ConstantBuffer<PushConstants> pc;

[shader("vertex")]
VSOutput main(VSInput input) {
  VSOutput output;

  output.fragTexCoord = input.position;

  // Remove translation from view matrix
  float3x3 viewRotation = (float3x3)ubo.view;
  float4 pos = mul(ubo.proj, float4(mul(viewRotation, input.position), 1.0));

  // Force z=1.0 at far plane
  output.position = float4(pos.x, pos.y, pos.w, pos.w);

  return output;
}
