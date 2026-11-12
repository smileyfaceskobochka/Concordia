import common;

// Depth-only vertex stage for every shadow pass.  `lightVP` already folds the
// object's model matrix in (CPU-side), so only one matrix rides the push
// constants.  Point-light shadows keep the standard 90-degree perspective
// depth; the fragment stage reconstructs the same value analytically.

struct VSInput {
  [[vk::location(0)]] float3 position : POSITION;
};

struct ShadowPush {
  /// light-space view-projection multiplied by the object's model matrix.
  float4x4 lightVP;
  /// x = unused (reserved for per-face/cascade metadata).
  float4 flags;
};

[[vk::push_constant]]
ConstantBuffer<ShadowPush> spc;

[shader("vertex")]
float4 main(VSInput input) : SV_Position {
  return mul(spc.lightVP, float4(input.position, 1.0));
}
