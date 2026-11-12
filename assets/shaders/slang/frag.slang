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

[[vk::binding(5, 0)]]
StructuredBuffer<GpuLight> lights;

// Shadow atlases.  All are depth images rendered with GL-convention
// projections (z_ndc in [-1, 1], window depth = 0.5*z_ndc + 0.5), so the
// fragment stage reconstructs the same depth analytically and PCF-compares.
// The point-light atlas stores the six faces of each light in consecutive
// array layers (slot*6 + face) and is sampled with a manual face mapping —
// never as a hardware cube, avoiding the GL/Vulkan cube convention mismatch.
[[vk::binding(6, 0)]]
Sampler2DArray<float> dirShadowMap;

[[vk::binding(7, 0)]]
Sampler2DArray<float> pointShadowMap;

[[vk::binding(9, 0)]]
Sampler2DArray<float> spotShadowMap;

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

// ---------------- SHADOWS ----------------
//
// All shadow atlases are depth images rendered with GL-convention projections
// (z_ndc in [-1, 1], window depth = 0.5 * z_ndc + 0.5); this stage reconstructs
// the same depth analytically and PCF-compares it against the stored depth.
// No comparison samplers: the compare is manual, so the GL/Vulkan cube
// convention mismatch never enters the picture.

// 3x3 PCF over an array layer.
float pcf(
    Sampler2DArray<float> map, float2 uv, float layer,
    float depthRef, float bias, float texel) {
  float lit = 0.0;
  [unroll]
  for (int y = -1; y <= 1; ++y) {
    [unroll]
    for (int x = -1; x <= 1; ++x) {
      float3 uvw = float3(uv + float2(float(x), float(y)) * texel, layer);
      float stored = map.SampleLevel(uvw, 0.0);
      lit += (depthRef - bias <= stored) ? 1.0 : 0.0;
    }
  }
  return lit / 9.0;
}

// Cascaded shadow map lookup for the scene's first shadow-casting directional
// light.  The cascade is selected by the fragment's positive view depth.
float sampleCSMShadow(float3 fragPos, float NdotL) {
  float4 viewPos = mul(ubo.view, float4(fragPos, 1.0));
  float viewDepth = max(-viewPos.z, 0.0);

  uint cascade = CASCADE_COUNT - 1;
  [unroll]
  for (uint i = 0u; i < CASCADE_COUNT - 1u; ++i) {
    if (viewDepth <= ubo.cascadeSplits[i]) {
      cascade = i;
      break;
    }
  }

  float4 lightPos = mul(ubo.dirShadowMat[cascade], float4(fragPos, 1.0));
  float3 ndc = lightPos.xyz / lightPos.w;
  if (abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0) {
    return 1.0;
  }
  float depthRef = 0.5 * ndc.z + 0.5;
  float2 uv = ndc.xy * 0.5 + 0.5;
  float bias = max(3.0 * (1.0 - NdotL), 1.0) * ubo.shadowTexel.x * 2.0 + 0.001;
  return pcf(dirShadowMap, uv, float(cascade), depthRef, bias, ubo.shadowTexel.x);
}

// Point-light lookup over the 2D-array atlas (six layers per slot), using the
// shared FACE_* basis tables — the same tables `nucleus` builds each face's
// look_at view from, so the manual uv mapping matches what was rasterised.
float samplePointShadow(
    float3 lightPos, float3 fragPos, float shadowFar, float NdotL, uint slot) {
  float3 delta = fragPos - lightPos;
  float distSq = dot(delta, delta);
  if (distSq < 1e-8) {
    return 1.0;
  }
  float3 dir = delta * rsqrt(distSq);

  float3 ad = abs(dir);
  uint face;
  if (ad.x >= ad.y && ad.x >= ad.z) {
    face = dir.x > 0.0 ? 0u : 1u;
  } else if (ad.y >= ad.z) {
    face = dir.y > 0.0 ? 2u : 3u;
  } else {
    face = dir.z > 0.0 ? 4u : 5u;
  }
  float3 f = FACE_FORWARDS[face];
  float3 r = FACE_RIGHTS[face];
  float3 u = FACE_UPS[face];

  float along = dot(delta, f);
  if (along <= 0.0) {
    return 1.0;
  }

  // GL-style perspective depth, reconstructed analytically from the view-space
  // distance along the face axis.
  float near = ubo.shadowTexel.w;
  float far = max(shadowFar, near + 0.1);
  float zNdc =
      (far + near) / (far - near) - 2.0 * far * near / ((far - near) * along);
  float depthRef = 0.5 * zNdc + 0.5;

  float t = dot(dir, f);
  float2 uv = 0.5 * float2(dot(dir, r) / t, dot(dir, u) / t) + 0.5;
  float bias = max(3.0 * (1.0 - NdotL), 1.0) * ubo.shadowTexel.z * 2.0 + 0.001;
  return pcf(pointShadowMap, uv, float(slot * 6u + face), depthRef, bias,
             ubo.shadowTexel.z);
}

// Spot-light lookup: one 2D-array layer per shadowed spot light.
float sampleSpotShadow(float3 fragPos, float NdotL, uint slot) {
  float4 lightPos = mul(ubo.spotShadowMat[slot], float4(fragPos, 1.0));
  float3 ndc = lightPos.xyz / lightPos.w;
  if (abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0) {
    return 1.0;
  }
  float depthRef = 0.5 * ndc.z + 0.5;
  float2 uv = ndc.xy * 0.5 + 0.5;
  float bias = max(3.0 * (1.0 - NdotL), 1.0) * ubo.shadowTexel.y * 2.0 + 0.001;
  return pcf(spotShadowMap, uv, float(slot), depthRef, bias, ubo.shadowTexel.y);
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
  //
  // Every scene light — directional, point and spot — lives in one storage
  // buffer (set 0, binding 5).  Directional lights contribute their colour
  // directly; point and spot lights fall off with inverse-square distance and
  // a soft range cutoff, spots additionally masked by their cone.

  float3 direct = float3(0.0, 0.0, 0.0);
  float3 coatDirect = float3(0.0, 0.0, 0.0);
  for (uint lightIndex = 0u; lightIndex < ubo.lightCount; ++lightIndex) {
    GpuLight light = lights[lightIndex];
    uint kind = uint(light.directionType.w + 0.5);

    float3 L;
    float3 radiance;

    if (kind == LIGHT_KIND_DIRECTIONAL) {
      if (dot(light.directionType.xyz, light.directionType.xyz) < 1e-8) {
        continue;
      }
      L = normalize(-light.directionType.xyz);
      radiance = light.colorRange.rgb * light.positionIntensity.w;
    } else {
      float3 toLight = light.positionIntensity.xyz - input.fragPos;
      float distanceSq = max(dot(toLight, toLight), 1e-4);
      L = toLight * rsqrt(distanceSq);
      float attenuation = 1.0 / (1.0 + distanceSq);
      radiance = light.colorRange.rgb * light.positionIntensity.w * attenuation;

      // Optional distance cutoff (light range, 0 = infinite).
      if (light.colorRange.a > 0.0 && distanceSq > light.colorRange.a * light.colorRange.a) {
        continue;
      }

      if (kind == LIGHT_KIND_SPOT) {
        // Cosine of the angle between the beam axis and the light→fragment
        // direction; outside the outer cone the light contributes nothing.
        float cosAngle = dot(-L, normalize(light.directionType.xyz));
        float cosInner = light.params.x;
        float cosOuter = max(light.params.y, 0.001);
        if (cosAngle <= cosOuter) {
          continue;
        }
        // Smooth falloff between the outer and inner cones.  cosOuter <
        // cosInner, so the interpolation is built by hand rather than with
        // `smoothstep` (which requires edge0 < edge1).
        float t = clamp((cosAngle - cosOuter) / (cosInner - cosOuter), 0.0, 1.0);
        radiance *= t * t * (3.0 - 2.0 * t);
      }
    }

    // Shadow lookup: `params.z >= 0` means the CPU assigned this light a
    // shadow slot (directional: the CSM atlas, point/spot: their slot index).
    if (light.params.z >= 0.0) {
      float shadow = 1.0;
      if (kind == LIGHT_KIND_SPOT) {
        shadow = sampleSpotShadow(
            input.fragPos, max(dot(N, L), 0.0), uint(light.params.z + 0.5));
      } else if (kind == LIGHT_KIND_POINT) {
        shadow = samplePointShadow(
            light.positionIntensity.xyz, input.fragPos, light.params.w,
            max(dot(N, L), 0.0), uint(light.params.z + 0.5));
      } else {
        shadow = sampleCSMShadow(input.fragPos, max(dot(N, L), 0.0));
      }
      radiance *= shadow;
    }

    direct += shadeDirect(
        N, V, L, radiance, albedo, F0, roughness, metallic, transmission, NdotV);
    coatDirect += shadeCoat(
        N, V, L, radiance, clearcoat, coatRoughness, NdotV);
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

  float3 color = ambient + direct * baseWeight + coatDirect +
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
