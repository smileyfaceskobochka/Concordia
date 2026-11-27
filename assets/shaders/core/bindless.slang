// The bindless texture heap.
//
// Material pipelines bind ONE combined-image-sampler array (set 1, binding
// 0) covering the whole heap; materials reference their five textures by
// index through push constants (`PushConstants.texIndices` /
// `emissiveIndex`).  The indices are pushed per draw, so they are
// dynamically uniform and plain Vulkan descriptor-array indexing applies —
// no descriptorIndexing feature is required.  The heap is filled with a
// default texture at startup, so every slot is valid even before a
// material's textures are written.
//
// Mirrors `BindlessLayout` in `machina` (count = MATERIAL_TEXTURE_HEAP) and
// the slot bookkeeping in `nucleus`.


public static const uint MATERIAL_TEXTURE_HEAP = 1024;

[[vk::binding(0, 1)]]
public Sampler2D<float4> materialTextures[MATERIAL_TEXTURE_HEAP];

/// Sample a heap texture, clamping the index into the valid range.
public float4 sampleMaterial(uint index, float2 uv) {
  return materialTextures[min(index, MATERIAL_TEXTURE_HEAP - 1)].Sample(uv);
}
