#version 460
layout (location = 0) in vec4 inColor;
layout (location = 0) out vec4 outColor;
layout (std140, binding = 0) uniform Tint
{
    vec4 tint;
} u;

void main()
{
    outColor = inColor * u.tint;
}
