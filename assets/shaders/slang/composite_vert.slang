struct VSOutput {
  float4 position : SV_Position;
  [[vk::location(0)]] float2 uv : TEXCOORD0;
};

// Fullscreen triangle: no vertex buffer, just three generated vertices.
[shader("vertex")]
VSOutput main(uint vertexId : SV_VertexID) {
  VSOutput output;
  float2 uv = float2(float((vertexId << 1) & 2), float(vertexId & 2));
  output.uv = uv;
  output.position = float4(uv * 2.0 - float2(1.0, 1.0), 0.0, 1.0);
  return output;
}
