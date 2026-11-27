// The default PBR material: glTF-flavoured texture unpacking.
//
// All five textures live in the bindless heap; the indices arrive via push
// constants.  Texture conventions follow glTF 2.0: roughness in G and
// metalness in B of the metallic-roughness map (linear), normal maps
// tangent-space unsigned, emission multiplied by factor and strength.


import core.frame;
import core.bindless;
import core.math;

/// Unpacked surface state for one fragment.
public struct StandardMaterial {
  public float3 albedo;
  public float alpha;
  public float roughness;
  public float metallic;
  public float transmission;
  public float ao;
  public float3 emissive;
  public float normalScale;
  /// Alpha-as-coverage threshold active (glTF `alphaMode: MASK`).
  public bool masked;
  public float alphaCutoff;
  public float clearcoat;
  public float clearcoatRoughness;
};

public StandardMaterial loadStandardMaterial(float2 uv) {
  StandardMaterial m;

  float4 albedoTex = sampleMaterial(uint(pc.texIndices.x + 0.5), uv);
  m.albedo = albedoTex.rgb * pc.baseColor.rgb;
  m.alpha = albedoTex.a * pc.baseColor.a;
  m.masked = pc.options.y > 0.5;
  m.alphaCutoff = pc.options.x;
  // glTF packs roughness in G and metalness in B (linear colour space).
  float2 mr = sampleMaterial(uint(pc.texIndices.z + 0.5), uv).gb;
  m.roughness = clamp(mr.x * pc.surface.x, 0.04, 1.0);
  m.metallic = clamp(mr.y * pc.surface.y, 0.0, 1.0);
  m.transmission = clamp(pc.surface.z, 0.0, 1.0);
  m.ao = sampleMaterial(uint(pc.texIndices.w + 0.5), uv).r;
  // glTF: emissive = emissiveTexture * emissiveFactor * emissiveStrength.
  m.emissive = sampleMaterial(uint(pc.emissiveIndex + 0.5), uv).rgb *
               pc.emissive.rgb * pc.emissive.a;
  m.normalScale = pc.surface.w;
  m.clearcoat = clamp(pc.options.z, 0.0, 1.0);
  m.clearcoatRoughness = clamp(pc.options.w, 0.0, 1.0);
  return m;
}

/// Sample the tangent-space normal map and transform it to world space
/// using the interpolated tangent frame.  Falls back to the geometric
/// normal when the tangent basis degenerates.
public float3 applyNormalMap(
    StandardMaterial m, float2 uv, float3 geometricNormal,
    float4 tangent, bool frontFacing) {
  float3 N = safeNormalize(geometricNormal, float3(0.0, 0.0, 1.0));

  float3 T = tangent.xyz - dot(tangent.xyz, N) * N;
  if (dot(T, T) <= 1e-6) {
    float3 up = abs(N.y) < 0.999 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
    T = cross(up, N);
  }
  T = normalize(T);

  float handedness = tangent.w < 0.0 ? -1.0 : 1.0;
  float3 B = normalize(cross(N, T)) * handedness;

  float3 tangentNormal = sampleMaterial(uint(pc.texIndices.y + 0.5), uv).xyz * 2.0 - 1.0;
  tangentNormal.xy *= m.normalScale;
  // Transform from tangent space to world space using the basis vectors
  // directly (in Slang `float3x3(T, B, N)` places T, B, N in rows).
  N = safeNormalize(
      tangentNormal.x * T + tangentNormal.y * B + tangentNormal.z * N,
      N);

  // Double-sided materials render their back faces too; invert the normal
  // so the lighting stays consistent on both sides.
  if (!frontFacing) {
    N = -N;
  }
  return N;
}
