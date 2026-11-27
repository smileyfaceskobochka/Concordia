// UI layer: blends the premultiplied, linear overlay target over the
// swapchain (ONE, ONE_MINUS_SRC_ALPHA).  Runs only when the overlay exists.
// Pair with `fullscreen.slang`'s vertex stage.


struct UIFSInput {
  [[vk::location(0)]] float2 uv : TEXCOORD0;
};

[[vk::binding(0, 0)]]
Sampler2D<float4> uiColor;

[shader("fragment")]
float4 FSMain(UIFSInput input) : SV_Target {
  return uiColor.Sample(input.uv);
}
