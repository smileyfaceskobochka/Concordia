// Image-based lighting: diffuse irradiance from nine SH coefficients and
// split-sum specular sampling of the equirect prefilter + BRDF LUT.


import core.frame;
import core.math;
import environment.sky;

/// Diffuse irradiance / π from nine SH coefficients.
public float3 irradianceSH(float3 n) {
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

/// Specular prefiltered radiance at a roughness-selected mip of the
/// equirect HDRI, scaled by the scene's IBL intensity.
public float3 samplePrefiltered(float3 reflectDir, float roughness) {
  return prefilterMap.SampleLevel(equirectUV(reflectDir), roughness * ENV_MAX_LOD).rgb *
         ubo.iblScale;
}

/// Split-sum environment BRDF (scale, bias) from the precomputed LUT.
public float2 sampleEnvBRDF(float NdotV, float roughness) {
  return brdfLUT.Sample(float2(NdotV, roughness)).rg;
}
