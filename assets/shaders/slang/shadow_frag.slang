import common;

// Depth-only fragment stage: the render pass writes depth from the rasterizer,
// nothing is output.  An empty entry point keeps the pipeline valid while the
// colour attachment list stays empty.

[shader("fragment")]
void main() {}
