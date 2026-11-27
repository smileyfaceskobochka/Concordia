// Unlit material fragment: base colour texture only, no lighting.  Pairs
// with `passes/forward.slang`'s vertex stage; textures come from the
// bindless heap (index 0 = the material's albedo slot).


import core.frame;
import core.bindless;

struct UFSInput {
  [[vk::location(0)]] float3 fragColor : COLOR;
  [[vk::location(1)]] float2 fragTexCoord : TEXCOORD0;
};

[shader("fragment")]
float4 main(UFSInput input) : SV_Target {
  float4 sampleColor = sampleMaterial(uint(pc.texIndices.x + 0.5), input.fragTexCoord) *
                       pc.baseColor;
  sampleColor.rgb *= input.fragColor;

  if (pc.options.y > 0.5 && sampleColor.a < pc.options.x) {
    discard;
  }

  return float4(sampleColor.rgb * sampleColor.a, sampleColor.a);
}
