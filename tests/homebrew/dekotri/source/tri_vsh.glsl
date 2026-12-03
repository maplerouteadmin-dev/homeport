#version 460
// Position as (x, y, w): clip space is (x*w, y*w, 0, w), so the vertex
// lands at (x, y) on screen while varyings need perspective correction.
layout (location = 0) in vec3 inPos;
layout (location = 1) in vec4 inColor;
layout (location = 0) out vec4 outColor;

void main()
{
    gl_Position = vec4(inPos.xy * inPos.z, 0.0, inPos.z);
    outColor = inColor;
}
