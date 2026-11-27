// Direct-light surface response: the base Cook-Torrance lobe and the
// KHR_materials_clearcoat layer, both evaluated for one punctual light.


import core.math;
import lighting.brdf;

/// Base BRDF for one punctual light, already multiplied by N·L.
public float3 shadeDirect(
    float3 N, float3 V, float3 L, float3 radiance,
    float3 albedo, float3 F0,
    float roughness, float metallic, float transmission, float NdotV) {
  float NdotL = max(dot(N, L), 0.0);
  if (NdotL <= 0.0) {
    return float3(0.0, 0.0, 0.0);
  }
  float3 H = safeNormalize(V + L, N);
  float NDF = DistributionGGX(N, H, roughness);
  float G = GeometrySmith(N, V, L, roughness);
  float3 F = fresnelSchlick(max(dot(H, V), 0.0), F0);
  // Transmitted light replaces the diffuse lobe; only the specular
  // reflection remains visible on the surface itself.
  float3 kD = (float3(1.0, 1.0, 1.0) - F) * (1.0 - metallic) * (1.0 - transmission);
  float3 spec = (NDF * G * F) / max(4.0 * NdotV * NdotL, 1e-4);
  return (kD * albedo / PI + spec) * radiance * NdotL;
}

/// Clearcoat specular for one punctual light.
public float3 shadeCoat(
    float3 N, float3 V, float3 L, float3 radiance,
    float clearcoat, float coatRoughness, float NdotV) {
  float NdotL = max(dot(N, L), 0.0);
  if (NdotL <= 0.0 || clearcoat <= 0.0) {
    return float3(0.0, 0.0, 0.0);
  }
  float3 H = safeNormalize(V + L, N);
  float ndf = DistributionGGX(N, H, max(coatRoughness, 0.001));
  float g = GeometrySmith(N, V, L, coatRoughness);
  float f = 0.04 + (1.0 - 0.04) * pow(1.0 - max(dot(H, V), 0.0), 5.0);
  return (ndf * g * f / max(4.0 * NdotV * NdotL, 1e-4)) *
         radiance * NdotL * clearcoat;
}
