import common;

struct FSInput {
  [[vk::location(0)]] float3 fragColor : COLOR;
  [[vk::location(1)]] float2 fragTexCoord : TEXCOORD0;
  [[vk::location(2)]] float3 fragNormal : NORMAL;
  [[vk::location(3)]] float3 fragPos : TEXCOORD1;
  [[vk::location(4)]] float4 fragTangent : TANGENT;
  bool frontFacing : SV_IsFrontFace;
};

[[vk::binding(0, 0)]]
ConstantBuffer<GlobalUBO> ubo;

[[vk::binding(1, 0)]]
Sampler2D<float4> skybox;

[[vk::binding(2, 0)]]
Sampler2D<float4> irradianceMap;

[[vk::binding(3, 0)]]
Sampler2D<float4> prefilterMap;

[[vk::binding(4, 0)]]
Sampler2D<float4> brdfLUT;

[[vk::binding(0, 1)]]
Sampler2D<float4> albedoMap;

[[vk::binding(1, 1)]]
Sampler2D<float4> normalMap;

[[vk::binding(2, 1)]]
Sampler2D<float4> metallicRoughnessMap;

[[vk::binding(3, 1)]]
Sampler2D<float4> aoMap;

[[vk::binding(4, 1)]]
Sampler2D<float4> emissiveMap;

[[vk::push_constant]]
ConstantBuffer<PushConstants> pc;

// Diffuse irradiance / π from nine SH coefficients.
float3 irradianceSH(float3 n) {
  float3 result = ubo.irradianceSH[0].rgb * 0.282095;
  result += ubo.irradianceSH[1].rgb * (0.488603 * n.y);
  result += ubo.irradianceSH[2].rgb * (0.488603 * n.z);
  result += ubo.irradianceSH[3].rgb * (0.488603 * n.x);
  result += ubo.irradianceSH[4].rgb * (1.092548 * n.x * n.y);
  result += ubo.irradianceSH[5].rgb * (1.092548 * n.y * n.z);
  result += ubo.irradianceSH[6].rgb * (0.315392 * (3.0 * n.z * n.z - 1.0));
  result += ubo.irradianceSH[7].rgb * (1.092548 * n.x * n.z);
  result += ubo.irradianceSH[8].rgb * (0.546274 * (n.x * n.x - n.y * n.y));
  return max(result, float3(0.0, 0.0, 0.0));
}

// ---------------- PBR ----------------

float DistributionGGX(float3 N, float3 H, float r) {
  float a = r * r;
  float a2 = a * a;
  float NdotH = max(dot(N, H), 0.0);
  float d = (NdotH * NdotH) * (a2 - 1.0) + 1.0;
  return a2 / max(PI * d * d, 1e-7);
}

float GeometrySchlickGGX(float NdotV, float r) {
  float k = ((r + 1.0) * (r + 1.0)) / 8.0;
  return NdotV / (NdotV * (1.0 - k) + k);
}

float GeometrySmith(float3 N, float3 V, float3 L, float r) {
  return GeometrySchlickGGX(max(dot(N, V), 0.0), r) *
         GeometrySchlickGGX(max(dot(N, L), 0.0), r);
}

float3 fresnelSchlick(float cosTheta, float3 F0) {
  return F0 + (1.0 - F0) * pow(1.0 - cosTheta, 5.0);
}

float3 fresnelSchlickRoughness(float cosTheta, float3 F0, float r) {
  return F0 + (max(float3(1.0 - r, 1.0 - r, 1.0 - r), F0) - F0) *
                pow(1.0 - cosTheta, 5.0);
}

// Base BRDF for one punctual light, already multiplied by N·L.
float3 shadeDirect(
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

// Clearcoat specular for one punctual light.
float3 shadeCoat(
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

// ---------------- MAIN ----------------

[shader("fragment")]
float4 main(FSInput input) : SV_Target {
  // --- TEXTURES ---

  float4 albedoTex = albedoMap.Sample(input.fragTexCoord);
  float3 albedo = albedoTex.rgb * pc.baseColor.rgb * input.fragColor;

  // Alpha-as-coverage (glTF `alphaMode: MASK`).
  float alpha = albedoTex.a * pc.baseColor.a;
  if (pc.options.y > 0.5 && alpha < pc.options.x) {
    discard;
  }

  // glTF packs roughness in G and metalness in B (linear colour space).
  float2 mr = metallicRoughnessMap.Sample(input.fragTexCoord).gb;
  float roughness = clamp(mr.x * pc.surface.x, 0.04, 1.0);
  float metallic = clamp(mr.y * pc.surface.y, 0.0, 1.0);
  float transmission = clamp(pc.surface.z, 0.0, 1.0);

  float ao = aoMap.Sample(input.fragTexCoord).r;
  // glTF: emissive = emissiveTexture * emissiveFactor * emissiveStrength.
  float3 emissive = emissiveMap.Sample(input.fragTexCoord).rgb * pc.emissive.rgb * pc.emissive.a;

  // --- NORMAL MAPPING ---

  float3 N = safeNormalize(input.fragNormal, float3(0.0, 0.0, 1.0));

  float3 T = input.fragTangent.xyz - dot(input.fragTangent.xyz, N) * N;
  if (dot(T, T) <= 1e-6) {
    float3 up = abs(N.y) < 0.999 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
    T = cross(up, N);
  }
  T = normalize(T);

  float handedness = input.fragTangent.w < 0.0 ? -1.0 : 1.0;
  float3 B = normalize(cross(N, T)) * handedness;

  float3 tangentNormal = normalMap.Sample(input.fragTexCoord).xyz * 2.0 - 1.0;
  tangentNormal.xy *= pc.surface.w;
  // Transform from tangent space to world space using the basis vectors directly
  // (in Slang `float3x3(T, B, N)` places T, B, N in rows, not columns).
  N = safeNormalize(
      tangentNormal.x * T + tangentNormal.y * B + tangentNormal.z * N,
      N);

  // Double-sided materials render their back faces too; invert the normal so
  // the lighting stays consistent on both sides.
  if (!input.frontFacing) {
    N = -N;
  }

  // --- VIEW ---

  float3 V = safeNormalize(ubo.viewPos.xyz - input.fragPos, N);
  float3 R = reflect(-V, N);

  float3 F0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);
  float NdotV = max(dot(N, V), 0.0);

  // --- CLEARCOAT (KHR_materials_clearcoat) ---
  //
  // The layer is a second GGX lobe on top of the base BRDF.  Its Fresnel term
  // both weights the layer and attenuates the base (including emission), as
  // described by the extension's `fresnel_coat` function.
  float clearcoat = clamp(pc.options.z, 0.0, 1.0);
  float coatRoughness = clamp(pc.options.w, 0.0, 1.0);
  float coatFresnel = 0.04 + (1.0 - 0.04) * pow(1.0 - abs(dot(V, N)), 5.0);
  float coatWeight = clamp(clearcoat * coatFresnel, 0.0, 1.0);

  // --- DIRECT LIGHT ---

  float3 direct = float3(0.0, 0.0, 0.0);
  float3 coatDirect = float3(0.0, 0.0, 0.0);
  if (dot(ubo.lightColor.rgb, ubo.lightColor.rgb) > 0.0 &&
      dot(ubo.lightDir.xyz, ubo.lightDir.xyz) > 1e-8) {
    float3 L = normalize(-ubo.lightDir.xyz);
    float3 radiance = ubo.lightColor.rgb;
    direct = shadeDirect(
        N, V, L, radiance, albedo, F0, roughness, metallic, transmission, NdotV);
    coatDirect = shadeCoat(
        N, V, L, radiance, clearcoat, coatRoughness, NdotV);
  }

  // --- POINT LIGHT ---
  //
  // An optional punctual light for enclosed scenes.  Intensity lives in the
  // position's `w`; zero disables the whole branch.  The inverse-square
  // falloff is softened at the origin so a light can sit inside a fixture.
  float3 pointDirect = float3(0.0, 0.0, 0.0);
  float3 pointCoat = float3(0.0, 0.0, 0.0);
  if (ubo.pointLightPosition.w > 0.0) {
    float3 toLight = ubo.pointLightPosition.xyz - input.fragPos;
    float distanceSq = max(dot(toLight, toLight), 1e-4);
    float3 pointL = toLight * rsqrt(distanceSq);
    float attenuation = 1.0 / (1.0 + distanceSq);
    float3 pointRadiance =
        ubo.pointLightColor.rgb * ubo.pointLightPosition.w * attenuation;

    pointDirect = shadeDirect(
        N, V, pointL, pointRadiance, albedo, F0, roughness, metallic, transmission, NdotV);
    pointCoat = shadeCoat(
        N, V, pointL, pointRadiance, clearcoat, coatRoughness, NdotV);
  }

  // --- IBL ---

  float3 F_ibl = fresnelSchlickRoughness(NdotV, F0, roughness);
  float3 kD_ibl = (float3(1.0, 1.0, 1.0) - F_ibl) * (1.0 - metallic) * (1.0 - transmission);

  float3 diffuse = irradianceSH(N) * albedo;

  float3 prefiltered =
      prefilterMap.SampleLevel(equirectUV(R), roughness * ENV_MAX_LOD).rgb * ubo.iblScale;

  float2 brdf = brdfLUT.Sample(float2(NdotV, roughness)).rg;

  float3 specIBL = prefiltered * (F_ibl * brdf.x + float3(brdf.y, brdf.y, brdf.y));

  float3 coatF_ibl = fresnelSchlickRoughness(NdotV, float3(0.04, 0.04, 0.04), coatRoughness);
  float3 coatPrefiltered = prefilterMap.SampleLevel(equirectUV(R), coatRoughness * ENV_MAX_LOD).rgb *
                           ubo.iblScale;
  float2 coatBrdf = brdfLUT.Sample(float2(NdotV, coatRoughness)).rg;
  float3 coatIBL =
      coatPrefiltered * (coatF_ibl * coatBrdf.x + float3(coatBrdf.y, coatBrdf.y, coatBrdf.y)) *
      clearcoat;

  float baseWeight = 1.0 - coatWeight;
  float3 ambient = (kD_ibl * diffuse + specIBL) * ao * baseWeight + coatIBL * ao;

  // --- FINAL ---

  float3 color = ambient + (direct + pointDirect) * baseWeight + coatDirect + pointCoat +
                 emissive * baseWeight;

  // Keep linear HDR radiance: the composite pass applies exposure, ACES and
  // either sRGB or PQ encoding depending on the swapchain.
  float coverage = alpha;
  float3 outRgb = color * alpha;
  if (transmission > 0.001) {
    coverage = (1.0 - transmission) * alpha;
    outRgb = color;
  }
  return float4(outRgb, coverage);
}
