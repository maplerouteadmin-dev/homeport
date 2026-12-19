using System;

namespace Ryujinx.Graphics.Shader.Translation
{
    [Flags]
    public enum TranslationFlags
    {
        None = 0,

        VertexA = 1 << 0,
        Compute = 1 << 1,
        DebugMode = 1 << 2,

        // Homeport: loads from memory a shader can write (shared, local, storage, global memory, images) stay where
        // they are, not folded into their use (see AstOptimizer).
        KeepMemoryLoads = 1 << 3,
    }
}
