// Cook-Torrance BRDF building blocks.  Pure math — no bindings.


import core.math;

public float DistributionGGX(float3 N, float3 H, float r) {
  float a = r * r;
  float a2 = a * a;
  float NdotH = max(dot(N, H), 0.0);
  float d = (NdotH * NdotH) * (a2 - 1.0) + 1.0;
  return a2 / max(PI * d * d, 1e-7);
}

public float GeometrySchlickGGX(float NdotV, float r) {
  float k = ((r + 1.0) * (r + 1.0)) / 8.0;
  return NdotV / (NdotV * (1.0 - k) + k);
}

public float GeometrySmith(float3 N, float3 V, float3 L, float r) {
  return GeometrySchlickGGX(max(dot(N, V), 0.0), r) *
         GeometrySchlickGGX(max(dot(N, L), 0.0), r);
}

public float3 fresnelSchlick(float cosTheta, float3 F0) {
  return F0 + (1.0 - F0) * pow(1.0 - cosTheta, 5.0);
}

public float3 fresnelSchlickRoughness(float cosTheta, float3 F0, float r) {
  return F0 + (max(float3(1.0 - r, 1.0 - r, 1.0 - r), F0) - F0) *
                pow(1.0 - cosTheta, 5.0);
}
