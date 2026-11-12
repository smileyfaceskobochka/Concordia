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
  [[vk::location(0)]] float3 fragColor : COLOR;
  [[vk::location(1)]] float2 fragTexCoord : TEXCOORD0;
  [[vk::location(2)]] float3 fragNormal : NORMAL;
  [[vk::location(3)]] float3 fragPos : TEXCOORD1;
  [[vk::location(4)]] float4 fragTangent : TANGENT;
};

[[vk::binding(0, 0)]]
ConstantBuffer<GlobalUBO> ubo;

[[vk::push_constant]]
ConstantBuffer<PushConstants> pc;

float3x3 inverse3x3(float3x3 m) {
  float3 row0 = m[0];
  float3 row1 = m[1];
  float3 row2 = m[2];
  float det = dot(row0, cross(row1, row2));
  if (abs(det) <= 1e-12) {
    return float3x3(
        float3(1.0, 0.0, 0.0),
        float3(0.0, 1.0, 0.0),
        float3(0.0, 0.0, 1.0));
  }
  return transpose(
      float3x3(cross(row1, row2), cross(row2, row0), cross(row0, row1))) / det;
}

[shader("vertex")]
VSOutput main(VSInput input) {
  VSOutput output;

  float4 worldPos = mul(pc.model, float4(input.position, 1.0));
  output.position = mul(ubo.proj, mul(ubo.view, worldPos));

  output.fragPos = worldPos.xyz;

  float3x3 normalMatrix = transpose(inverse3x3((float3x3)pc.model));

  output.fragNormal = safeNormalize(
      mul(normalMatrix, input.normal),
      float3(0.0, 0.0, 1.0));

  output.fragTangent.xyz = safeNormalize(
      mul(normalMatrix, input.tangent.xyz),
      float3(1.0, 0.0, 0.0));
  output.fragTangent.w = input.tangent.w == 0.0 ? 1.0 : input.tangent.w;

  output.fragColor = input.color;
  output.fragTexCoord = input.uv;

  return output;
}
