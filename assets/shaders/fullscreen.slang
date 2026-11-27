// Shared fullscreen-triangle vertex stage.  Passes that shade the whole
// target (tonemap today, post-processing later) import this and compile
// their own fragment entry against it.


struct FSFullscreen {
  float4 position : SV_Position;
  [[vk::location(0)]] float2 uv : TEXCOORD0;
};

// Fullscreen triangle: no vertex buffer, just three generated vertices.
[shader("vertex")]
FSFullscreen main(uint vertexId : SV_VertexID) {
  FSFullscreen output;
  float2 uv = float2(float((vertexId << 1) & 2), float(vertexId & 2));
  output.uv = uv;
  output.position = float4(uv * 2.0 - float2(1.0, 1.0), 0.0, 1.0);
  return output;
}
