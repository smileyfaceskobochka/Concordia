// Sky pass: renders the equirect HDRI at the far plane.  Writes linear
// radiance into the HDR scene target; tone mapping happens in the
// composite pass.


import core.frame;
import environment.sky;

struct SkyVSInput {
  [[vk::location(0)]] float3 position : POSITION;
  [[vk::location(1)]] float3 color : COLOR;
  [[vk::location(2)]] float3 normal : NORMAL;
  [[vk::location(3)]] float2 uv : TEXCOORD0;
  [[vk::location(4)]] float4 tangent : TANGENT;
};

struct SkyVSOutput {
  float4 position : SV_Position;
  [[vk::location(0)]] float3 fragTexCoord : TEXCOORD0;
};

[shader("vertex")]
SkyVSOutput main(SkyVSInput input) {
  SkyVSOutput output;

  output.fragTexCoord = input.position;

  // Remove translation from view matrix.
  float3x3 viewRotation = (float3x3)ubo.view;
  float4 pos = mul(ubo.proj, float4(mul(viewRotation, input.position), 1.0));

  // Force z=1.0 at far plane.
  output.position = float4(pos.x, pos.y, pos.w, pos.w);

  return output;
}

struct SkyFSInput {
  [[vk::location(0)]] float3 fragTexCoord : TEXCOORD0;
};

[shader("fragment")]
float4 FSMain(SkyFSInput input) : SV_Target {
  // Explicit level 0: implicit derivatives explode at the equirect seam and
  // would select a blurry mip along the vertical wrap.
  return float4(sampleSky(input.fragTexCoord), 1.0);
}
