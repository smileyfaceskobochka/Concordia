// Forward PBR pass (vertex stage): world transform + tangent frame.
// All frame state (set 0) and the push-constant block come from
// `core.frame`; material textures are indexed through the bindless heap.


import core.frame;
import core.math;

struct VSInput {
  [[vk::location(0)]] float3 position : POSITION;
  [[vk::location(1)]] float3 color : COLOR;
  [[vk::location(2)]] float3 normal : NORMAL;
  [[vk::location(3)]] float2 uv : TEXCOORD0;
  [[vk::location(4)]] float4 tangent : TANGENT;
};

struct VSOutput {
  float4 position : SV_Position;
  [[vk::location(0)]] float3 fragColor : COLOR;
  [[vk::location(1)]] float2 fragTexCoord : TEXCOORD0;
  [[vk::location(2)]] float3 fragNormal : NORMAL;
  [[vk::location(3)]] float3 fragPos : TEXCOORD1;
  [[vk::location(4)]] float4 fragTangent : TANGENT;
};

// Vertex normals/tangents use the inverse-transpose of the model's upper
// 3x3 (exact for uniform scale, correct for sheared basis changes).
float3x3 inverse3x3(float3x3 m) {
  float3 row0 = m[0];
  float3 row1 = m[1];
  float3 row2 = m[2];
  float det = dot(row0, cross(row1, row2));
  if (abs(det) <= 1e-12) {
    return float3x3(
        float3(1.0, 0.0, 0.0),
        float3(0.0, 1.0, 0.0),
        float3(0.0, 0.0, 1.0));
  }
  return transpose(
      float3x3(cross(row1, row2), cross(row2, row0), cross(row0, row1))) / det;
}

[shader("vertex")]
VSOutput main(VSInput input) {
  VSOutput output;

  float4 worldPos = mul(pc.model, float4(input.position, 1.0));
  output.position = mul(ubo.proj, mul(ubo.view, worldPos));

  output.fragPos = worldPos.xyz;

  float3x3 normalMatrix = transpose(inverse3x3((float3x3)pc.model));

  output.fragNormal = safeNormalize(
      mul(normalMatrix, input.normal),
      float3(0.0, 0.0, 1.0));

  output.fragTangent.xyz = safeNormalize(
      mul(normalMatrix, input.tangent.xyz),
      float3(1.0, 0.0, 0.0));
  output.fragTangent.w = input.tangent.w == 0.0 ? 1.0 : input.tangent.w;

  output.fragColor = input.color;
  output.fragTexCoord = input.uv;

  return output;
}

// ---------------------------------------------------------------------
// Fragment stage
// ---------------------------------------------------------------------

import core.frame;
import core.math;
import lighting.pbr;
import lighting.brdf;
import lighting.ibl;
import lighting.shadows;
import materials.standard;
import environment.sky;
import core.types;

struct FSInput {
  [[vk::location(0)]] float3 fragColor : COLOR;
  [[vk::location(1)]] float2 fragTexCoord : TEXCOORD0;
  [[vk::location(2)]] float3 fragNormal : NORMAL;
  [[vk::location(3)]] float3 fragPos : TEXCOORD1;
  [[vk::location(4)]] float4 fragTangent : TANGENT;
  bool frontFacing : SV_IsFrontFace;
  /// Pixel-center coordinates (SV_Position as fragment input) — feeds the
  /// PCSS kernel's per-pixel dither.
  float4 position : SV_Position;
};

/// Fragment outputs: linear HDR colour at location 0, then one
/// single-channel shadow-visibility history attachment per shadowed light
/// (locations 1..): 1 = CSM, 2.. = spot slots, then point slots.  Each
/// light's temporally accumulated term lands in its own layer and is read
/// back next visible frame (see `shadows.slang`).
struct FSOutput {
  [[vk::location(0)]] float4 color : SV_Target0;
  [[vk::location(1)]] float visCSM : SV_Target1;
  [[vk::location(2)]] float visSpot0 : SV_Target2;
  [[vk::location(3)]] float visSpot1 : SV_Target3;
  [[vk::location(4)]] float visPoint0 : SV_Target4;
  [[vk::location(5)]] float visPoint1 : SV_Target5;
};

[shader("fragment")]
FSOutput FSMain(FSInput input) : SV_Target {
  StandardMaterial material = loadStandardMaterial(input.fragTexCoord);

  // Alpha-as-coverage (glTF `alphaMode: MASK`).
  if (material.masked && material.alpha < material.alphaCutoff) {
    discard;
  }

  float3 albedo = material.albedo * input.fragColor;

  // --- NORMAL MAPPING ---

  float3 N = applyNormalMap(
      material, input.fragTexCoord, input.fragNormal, input.fragTangent,
      input.frontFacing);
  float3 geomN = safeNormalize(
      input.frontFacing ? input.fragNormal : -input.fragNormal,
      N);

  // --- VIEW ---

  float3 V = safeNormalize(ubo.viewPos.xyz - input.fragPos, N);
  float3 R = reflect(-V, N);

  float roughness = material.roughness;
  float metallic = material.metallic;
  float transmission = material.transmission;
  float ao = material.ao;

  float3 F0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);
  float NdotV = max(dot(N, V), 0.0);

  // --- CLEARCOAT (KHR_materials_clearcoat) ---
  //
  // The layer is a second GGX lobe on top of the base BRDF.  Its Fresnel
  // term both weights the layer and attenuates the base (including
  // emission), as described by the extension's `fresnel_coat` function.
  float clearcoat = material.clearcoat;
  float coatRoughness = material.clearcoatRoughness;
  float coatFresnel = 0.04 + (1.0 - 0.04) * pow(1.0 - abs(dot(V, N)), 5.0);
  float coatWeight = clamp(clearcoat * coatFresnel, 0.0, 1.0);

  // --- DIRECT LIGHT ---
  //
  // Every scene light — directional, point and spot — lives in one storage
  // buffer.  Directional lights contribute their colour directly; point and
  // spot lights fall off with inverse-square distance and a soft range
  // cutoff, spots additionally masked by their cone.

  float3 direct = float3(0.0, 0.0, 0.0);
  float3 coatDirect = float3(0.0, 0.0, 0.0);
  // Temporally accumulated shadow visibility, one term per shadowed light,
  // written to the history attachments and read back next visible frame
  // (see `shadows.slang`).  Unoccupied slots stay 1 (the attachment clears
  // cover fragments the light loop never reaches).
  float accumulatedVis[5] = {1.0, 1.0, 1.0, 1.0, 1.0};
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
      if (light.colorRange.a > 0.0 &&
          distanceSq > light.colorRange.a * light.colorRange.a) {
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
    // shadow slot (directional: the CSM atlas, point/spot: their slot
    // index).  Back-facing geometry gets no light contribution anyway, so
    // skip the (PCSS-costly) lookup when the geometric NdotL is zero.
    float geomNdotL = max(dot(geomN, L), 0.0);
    if (light.params.z >= 0.0 && geomNdotL > 0.0) {
      float shadow = 1.0;
      if (kind == LIGHT_KIND_SPOT) {
        // Spot faces are rasterized with the normalized ray distance
        // (see shadows.slang); `params.w` carries the far they were
        // rasterized with and the outer cone gives the face's half-fov
        // tangent for the world-unit bias.
        shadow = sampleSpotShadow(
            light.positionIntensity.xyz, input.fragPos,
            geomN, geomNdotL, light.params.w,
            sqrt(1.0 / (light.params.y * light.params.y) - 1.0),
            uint(light.params.z + 0.5), input.position.xy);
        accumulatedVis[1 + uint(light.params.z + 0.5)] = shadow;
      } else if (kind == LIGHT_KIND_POINT) {
        shadow = samplePointShadow(
            light.positionIntensity.xyz, input.fragPos,
            geomN, geomNdotL, light.params.w, uint(light.params.z + 0.5),
            input.position.xy);
        accumulatedVis[3 + uint(light.params.z + 0.5)] = shadow;
      } else {
        shadow = sampleCSMShadow(
            input.fragPos, geomN, geomNdotL, input.position.xy);
        accumulatedVis[0] = shadow;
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

  float3 prefiltered = samplePrefiltered(R, roughness);
  float2 brdf = sampleEnvBRDF(NdotV, roughness);
  float3 specIBL = prefiltered * (F_ibl * brdf.x + float3(brdf.y, brdf.y, brdf.y));

  float3 coatF_ibl = fresnelSchlickRoughness(NdotV, float3(0.04, 0.04, 0.04), coatRoughness);
  float3 coatPrefiltered = samplePrefiltered(R, coatRoughness);
  float2 coatBrdf = sampleEnvBRDF(NdotV, coatRoughness);
  float3 coatIBL =
      coatPrefiltered * (coatF_ibl * coatBrdf.x + float3(coatBrdf.y, coatBrdf.y, coatBrdf.y)) *
      clearcoat;

  float baseWeight = 1.0 - coatWeight;
  float3 ambient = (kD_ibl * diffuse + specIBL) * ao * baseWeight + coatIBL * ao;

  // --- FINAL ---

  float3 color = ambient + direct * baseWeight + coatDirect +
                 material.emissive * baseWeight;

  // Keep linear HDR radiance: the composite pass applies exposure, ACES and
  // either sRGB or PQ encoding depending on the swapchain.
  float coverage = material.alpha;
  float3 outRgb = color * material.alpha;
  if (transmission > 0.001) {
    coverage = (1.0 - transmission) * material.alpha;
    outRgb = color;
  }
  FSOutput output;
  output.color = float4(outRgb, coverage);
  // Fully lit fragments carry no shadow term; the temporal blend keeps the
  // history there at 1 so re-entering shadow starts from a clean estimate.
  output.visCSM = accumulatedVis[0];
  output.visSpot0 = accumulatedVis[1];
  output.visSpot1 = accumulatedVis[2];
  output.visPoint0 = accumulatedVis[3];
  output.visPoint1 = accumulatedVis[4];
  return output;
}
