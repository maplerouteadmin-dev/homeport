// swrc_xlate: Maxwell shader code -> SPIR-V (Vulkan) with Ryujinx's shader translator.
//
// Adapted from totk-pc-recomp's tools/xlate/Program.cs (MIT, Copyright (c) 2026 jhaizhou; see LICENSE.totk-pc-recomp),
// itself from MacNativeGames' totk_xlate and D2R Mobile's dmsh_xlate. Changes here: the TotK-specific hooks (motion
// vectors, zeroed locals) are gone, and messages are in English.
//
// Protocol (stdout carries replies only; diagnostics go to stderr):
//   swrc_xlate --serve              one request per stdin line: {"job": {...}, "out": "<dir>"}; one reply line per
//                                   request: "ok <key>" or "fail <key> <message>".
//   swrc_xlate <jobs.json> <outdir> batch mode: a JSON array of jobs; exit 1 if any failed.
//   job: { "key", "stage": "vs|tcs|tes|gs|ps|cs", "code": path (graphics: 0x50-byte SPH + instructions; compute:
//          instructions), "c1": hex (the program's constant bank, for indirect branch tables),
//          "tex": {slot: type}, "img": {slot: {type, fmt}}, "attr": {loc: float|sint|uint}, "fout": {idx: ...},
//          "local": [x, y, z], "shared": bytes, "debug": bool, "reduced": bool, "softfloat64": bool,
//          "early_fragment_tests": bool, "sbuf_align": int, "subgroup": int, "gather_bias": int,
//          "tex_from_images": bool, "keep_memory_loads": bool, "bindless_predicated": bool,
//          "tess": [domain 0 lines|1 triangles|2 quads, spacing 0 equal|1 odd|2 even, clockwise 0|1],
//          "tfb": {"strides": [4 ints], "locs": [4 hex strings: 128 output word indices each, 0xff unused]} }
//   Output: <out>/<key>.spv and <out>/<key>.res.json (resource bindings, queried slots, notes).
//
// NVN conventions: user uniform buffers are banks c3 and up; the driver bank c2 holds separate texture handles
// at byte 0x168 + 8 * slot and sampler handles at 0x568 + 8 * slot.
using Ryujinx.Common.Memory;
using Ryujinx.Graphics.Shader;
using Ryujinx.Graphics.Shader.Translation;
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Nodes;

static class SwrcXlate
{
    const int TexBase = 0x168, SampBase = 0x568;

    sealed class Accessor : IGpuAccessor
    {
        readonly byte[] _code;
        readonly JsonObject _job;
        readonly byte[] _c1;
        int _binding = 1;
        public readonly List<string> Notes = new();
        public readonly SortedSet<int> TexQueried = new(), ImgQueried = new();
        // "tex_from_images": types of texture handles found on no table, taken from image operations on the same
        // handle in the same shader (a first translation finds them; see Translate).
        public readonly Dictionary<int, SamplerType> HandleTypes = new();

        public Accessor(byte[] code, JsonObject job)
        {
            _code = code;
            _job = job;
            _c1 = job["c1"] is JsonNode h ? Convert.FromHexString((string)h) : Array.Empty<byte>();
            // Transform feedback, emulated: the vertex shader stores its captured outputs into four storage buffers,
            // bindings 1-4 (ResourceReservations), at the offsets and vertex count in the support buffer.
            if (job["tfb"] is JsonObject tfb)
            {
                _tfbStrides = tfb["strides"].AsArray().Select(n => (int)n).ToArray();
                _tfbLocs = tfb["locs"].AsArray().Select(n => Convert.FromHexString((string)n)).ToArray();
                _binding = 1 + 4;
            }
        }

        readonly int[] _tfbStrides;
        readonly byte[][] _tfbLocs;
        public bool QueryTransformFeedbackEnabled() => _tfbStrides != null;
        public bool QueryHostSupportsTransformFeedback() => false;
        public ReadOnlySpan<byte> QueryTransformFeedbackVaryingLocations(int bufferIndex) =>
            _tfbLocs != null && bufferIndex < _tfbLocs.Length ? _tfbLocs[bufferIndex] : ReadOnlySpan<byte>.Empty;
        public int QueryTransformFeedbackStride(int bufferIndex) =>
            _tfbStrides != null && bufferIndex < _tfbStrides.Length ? _tfbStrides[bufferIndex] : 0;

        // Indirect branch (BRX) tables are read from c1 with LDC.
        public uint ConstantBuffer1Read(int offset)
        {
            if (offset >= 0 && offset + 4 <= _c1.Length) return BitConverter.ToUInt32(_c1, offset);
            Notes.Add($"c1 read out of range at +{offset:X} (c1 is {_c1.Length} bytes)");
            return 0;
        }

        // Every resource in set 0 with its own binding number; res.json maps them back to slots.
        public SetBindingPair CreateConstantBufferBinding(int index) => new(0, _binding++);
        public SetBindingPair CreateImageBinding(int count, bool isBuffer) { int b = _binding; _binding += count; return new(0, b); }
        public SetBindingPair CreateStorageBufferBinding(int index) => new(0, _binding++);
        public SetBindingPair CreateTextureBinding(int count, bool isBuffer) { int b = _binding; _binding += count; return new(0, b); }
        public ReadOnlySpan<ulong> GetCode(ulong address, int minimumSize) =>
            MemoryMarshal.Cast<byte, ulong>(new ReadOnlySpan<byte>(_code)[(int)address..]);
        public int QuerySamplerArrayLengthFromPool() => 32;
        // "tex_table" (per game): how many texture handles a table in one of the program's own uniform buffers
        // holds. An index past the length is clamped to the last entry.
        public int QueryTextureArrayLengthFromBuffer(int slot) => _job["tex_table"] is JsonNode n ? (int)n : 32;
        public int QueryTextureArrayLengthFromPool() => 32;

        string Get(string table, int slot) =>
            _job[table] is JsonObject t && t[slot.ToString()] is JsonNode n ? (n is JsonObject o ? (string)o["type"] : (string)n) : null;

        static int TexSlot(int handle, int cbufSlot)
        {
            (int off0, _, _) = TextureHandle.UnpackOffsets(handle);
            int bytes = off0 * 4;
            bool bank2 = cbufSlot < 0 || (cbufSlot & 0xffff) == 2;
            return bank2 && bytes >= TexBase && bytes < SampBase && (bytes - TexBase) % 8 == 0 ? (bytes - TexBase) / 8 : -1;
        }

        public SamplerType QuerySamplerType(int handle, int cbufSlot = -1)
        {
            int slot = TexSlot(handle, cbufSlot);
            if (slot >= 0) TexQueried.Add(slot);
            string t = slot >= 0 ? Get("tex", slot) ?? Get("img", slot) : null;
            if (t == null && HandleTypes.TryGetValue(handle, out SamplerType ht))
            {
                Notes.Add($"texture handle {handle:X} (bank {cbufSlot}, slot {slot}): type {ht} of the image on that handle");
                return ht;
            }
            if (t == null) { Notes.Add($"texture handle {handle:X} (bank {cbufSlot}, slot {slot}) has no type; using 2D"); return SamplerType.Texture2D; }
            if (t.EndsWith("_depth")) t = t[..^6];
            return t switch
            {
                "1d" => SamplerType.Texture1D,
                "1darray" => SamplerType.Texture1D | SamplerType.Array,
                "buffer" => SamplerType.TextureBuffer,
                "2darray" => SamplerType.Texture2D | SamplerType.Array,
                "2dms" => SamplerType.Texture2D | SamplerType.Multisample,
                "2dmsarray" => SamplerType.Texture2D | SamplerType.Multisample | SamplerType.Array,
                "3d" => SamplerType.Texture3D,
                "cube" => SamplerType.TextureCube,
                "cubearray" => SamplerType.TextureCube | SamplerType.Array,
                _ => SamplerType.Texture2D,
            };
        }

        public TextureFormat QueryTextureFormat(int handle, int cbufSlot = -1)
        {
            int slot = TexSlot(handle, cbufSlot);
            if (slot >= 0) ImgQueried.Add(slot);
            string f = _job["img"] is JsonObject t && slot >= 0 && t[slot.ToString()] is JsonObject o ? (string)o["fmt"] : null;
            if (f == null) { Notes.Add($"image handle {handle:X} slot {slot} has no format; using R8G8B8A8Unorm"); return TextureFormat.R8G8B8A8Unorm; }
            return Enum.TryParse(f, true, out TextureFormat tf) ? tf : TextureFormat.R8G8B8A8Unorm;
        }

        int Local(int i) => _job["local"] is JsonArray a && a.Count > i ? (int)a[i] : 1;
        public int QueryComputeLocalSizeX() => Local(0);
        public int QueryComputeLocalSizeY() => Local(1);
        public int QueryComputeLocalSizeZ() => Local(2);
        public int QueryComputeSharedMemorySize() => _job["shared"] is JsonNode n ? (int)n : 0;

        static AttributeType Attr(string s) => s switch { "sint" => AttributeType.Sint, "uint" => AttributeType.Uint, _ => AttributeType.Float };

        public GpuGraphicsState QueryGraphicsState()
        {
            Array32<AttributeType> attr = default;
            Array8<AttributeType> fout = default;
            if (_job["attr"] is JsonObject a) foreach (var kv in a) attr[int.Parse(kv.Key)] = Attr((string)kv.Value);
            if (_job["fout"] is JsonObject f) foreach (var kv in f) fout[int.Parse(kv.Key)] = Attr((string)kv.Value);
            bool earlyZ = _job["early_fragment_tests"] is JsonValue ez && ez.TryGetValue<bool>(out bool eb) && eb;
            // The alpha test, done in the shader as on Maxwell: [NVN AlphaFunc (1 never .. 8 always), reference].
            AlphaTestOp alphaOp = AlphaTestOp.Always;
            float alphaRef = 0f;
            if (_job["alpha_test"] is JsonArray at && at.Count == 2)
            {
                alphaOp = (AlphaTestOp)(int)at[0];
                alphaRef = (float)at[1];
            }
            // VK_EXT_depth_clip_control handles NVN's [-1, 1] depth, so the shader is never rewritten for it.
            // A tessellation evaluation shader's mode: [domain, spacing as Maxwell numbers it, clockwise].
            TessPatchType patch = TessPatchType.Triangles;
            TessSpacing spacing = TessSpacing.EqualSpacing;
            bool tessCw = false;
            if (_job["tess"] is JsonArray tm && tm.Count == 3)
            {
                patch = (TessPatchType)(int)tm[0];
                spacing = (int)tm[1] switch { 1 => TessSpacing.FractionalOddSpacing, 2 => TessSpacing.FractionalEventSpacing, _ => TessSpacing.EqualSpacing };
                tessCw = (int)tm[2] != 0;
            }
            return new GpuGraphicsState(earlyZ, InputTopology.Triangles, tessCw, patch, spacing,
                false, false, false, false, false, 1f, alphaOp, alphaRef, attr, false, fout, false,
                false /* no Y flip */, true /* origin upper-left */, false);
        }

        public bool QueryHostSupportsDepthClipControl() => true;
        // NVIDIA's alone: a passthrough geometry shader becomes an ordinary one.
        public bool QueryHostSupportsGeometryShaderPassthrough() => false;
        // Render targets whose format is an unsigned float: "uflt": [rt, ...].
        public bool QueryFlushUnsignedFloatOutput(int rtIndex) =>
            _job["uflt"] is JsonArray u && u.Any(n => (int)n == rtIndex);
        // Vulkan needs constant texture offsets; non-constant ones are emulated.
        public bool QueryHostSupportsNonConstantTextureOffset() => false;
        public bool QueryHostSupportsShaderFloat64() => _job["softfloat64"] is not JsonValue v || !(v.TryGetValue<bool>(out bool b) && b);
        public bool QueryHostSupportsTextureShadowLod() => true;
        // A texture picked from a table per pixel (the "tex_table" games: Tomodachi Life's ground) is
        // indexed non-uniformly: decorated so, or AMD's GPUs use one lane's index for a whole wave
        // (blocks of the wrong ground along paths and borders on a Steam Deck; NVIDIA's don't care).
        public bool QueryHostSupportsShaderNonUniformIndexing() => _job["tex_table"] is JsonNode;
        public int QueryHostGatherBiasPrecision() => _job["gather_bias"] is JsonNode n ? (int)n : 0;
        // "bindless_predicated" (per game): bindless texture handles followed through predicated moves (see
        // FollowPredicatedHandle in the vendored translator).
        public bool QueryBindlessHandleThroughPredicates() => _job["bindless_predicated"] is JsonNode n && (bool)n;
        public bool QueryHostReducedPrecision() => _job["reduced"] is JsonNode n && (bool)n;
        public bool QueryHasUnalignedStorageBuffer() => _job["sbuf_align"] is JsonNode;
        public int QueryHostStorageBufferOffsetAlignment() => _job["sbuf_align"] is JsonNode n ? (int)n : 16;
        public int QueryHostSubgroupSize() => _job["subgroup"] is JsonNode n ? (int)n : 32;
    }

    static TranslationFlags StageFlags(string stage) => stage == "cs" ? TranslationFlags.Compute : 0;

    internal static string Translate(JsonObject job, string outDir)
    {
        string key = (string)job["key"];
        try
        {
            byte[] code = File.ReadAllBytes((string)job["code"]);
            var acc = new Accessor(code, job);
            var flags = (job["debug"] is JsonNode dbg && !(bool)dbg ? 0 : TranslationFlags.DebugMode) | StageFlags((string)job["stage"]);
            // "keep_memory_loads" (per game): loads from memory the shader writes stay in place (see
            // TranslationFlags.KeepMemoryLoads in the vendored translator).
            if (job["keep_memory_loads"] is JsonNode kml && (bool)kml)
            {
                flags |= TranslationFlags.KeepMemoryLoads;
            }
            var ctx = Translator.CreateContext(0, acc, new TranslationOptions(TargetLanguage.Spirv, TargetApi.Vulkan, flags));
            ShaderProgram p = ctx.Translate();
            // "tex_from_images" (per game): a texture handle on no table (a size query or fetch on the handle of an
            // image the shader also writes) took the 2D default; when the shader's image operations on that handle
            // give its type, translate again with it. Final Fantasy Resonance's compute shaders query the size of
            // the 3D images they fill; as 2D the query bound a 2D view of a 3D image (the Deck's driver crashed).
            if (job["tex_from_images"] is JsonNode tfi && (bool)tfi)
            {
                var types = new Dictionary<int, SamplerType>();
                foreach (var img in p.Info.Images)
                    if (img.CbufSlot == -1 || (img.CbufSlot & 0xffff) == 2) types[img.HandleIndex] = img.Type & ~SamplerType.Shadow;
                bool again = false;
                foreach (var tex in p.Info.Textures)
                    if ((tex.CbufSlot == -1 || (tex.CbufSlot & 0xffff) == 2) && types.TryGetValue(tex.HandleIndex, out SamplerType it) && it != tex.Type)
                        again = true;
                if (again)
                {
                    acc = new Accessor(code, job);
                    foreach (var kv in types) acc.HandleTypes[kv.Key] = kv.Value;
                    ctx = Translator.CreateContext(0, acc, new TranslationOptions(TargetLanguage.Spirv, TargetApi.Vulkan, flags));
                    p = ctx.Translate();
                }
            }
            File.WriteAllBytes(Path.Combine(outDir, key + ".spv"), p.BinaryCode);
            // SWRC_XLATE_GLSL=1: also write the shader as GLSL (reading what a shader does).
            if (Environment.GetEnvironmentVariable("SWRC_XLATE_GLSL") != null)
            {
                var g = Translator.CreateContext(0, new Accessor(code, job), new TranslationOptions(TargetLanguage.Glsl, TargetApi.OpenGL, flags)).Translate();
                File.WriteAllText(Path.Combine(outDir, key + ".glsl"), g.Code);
            }
            var res = new JsonObject
            {
                ["key"] = key,
                ["stage"] = (string)job["stage"],
                ["notes"] = new JsonArray(acc.Notes.ConvertAll(n => (JsonNode)n).ToArray()),
                ["cbufs"] = new JsonArray(),
                ["sbufs"] = new JsonArray(),
                ["textures"] = new JsonArray(),
                ["images"] = new JsonArray(),
                ["uses_frag_coord"] = p.Info.UsesFragCoord,
                ["frag_out_map"] = p.Info.FragmentOutputMap,
                ["tex_queried"] = new JsonArray(acc.TexQueried.Select(x => (JsonNode)x).ToArray()),
                ["img_queried"] = new JsonArray(acc.ImgQueried.Select(x => (JsonNode)x).ToArray()),
                // Transform feedback buffer i is storage binding tfe_base + i.
                ["tfe_base"] = acc.QueryTransformFeedbackEnabled() && (string)job["stage"] == "vs" ? 1 : -1,
            };
            foreach (var b in p.Info.CBuffers) res["cbufs"].AsArray().Add((JsonNode)new JsonObject { ["binding"] = b.Binding, ["slot"] = b.Slot });
            foreach (var b in p.Info.SBuffers)
                res["sbufs"].AsArray().Add((JsonNode)new JsonObject
                {
                    ["binding"] = b.Binding, ["slot"] = b.Slot, ["cb_slot"] = b.SbCbSlot, ["cb_offset"] = b.SbCbOffset, ["flags"] = (int)b.Flags,
                });
            foreach (var (list, name) in new[] { (p.Info.Textures, "textures"), (p.Info.Images, "images") })
                foreach (var t in list)
                    res[name].AsArray().Add((JsonNode)new JsonObject
                    {
                        ["binding"] = t.Binding, ["type"] = (int)t.Type, ["format"] = t.Format.ToString(), ["cbuf_slot"] = t.CbufSlot,
                        ["handle"] = t.HandleIndex, ["array"] = t.ArrayLength, ["separate"] = t.Separate, ["flags"] = (int)t.Flags,
                    });
            File.WriteAllText(Path.Combine(outDir, key + ".res.json"), res.ToJsonString(new JsonSerializerOptions { WriteIndented = true }));
            return null;
        }
        catch (Exception e)
        {
            if (Environment.GetEnvironmentVariable("SWRC_XLATE_STACK") != null) Console.Error.WriteLine(e.StackTrace);
            return $"{e.GetType().Name}: {e.Message.Split('\n')[0]}";
        }
    }

    static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--serve")
        {
            // UTF-8 both ways, not the console's code page: a game folder with
            // Japanese in its name gave paths that didn't exist (Golf Story).
            var utf8 = new System.Text.UTF8Encoding(false);
            var input = new StreamReader(Console.OpenStandardInput(), utf8);
            var output = new StreamWriter(Console.OpenStandardOutput(), utf8) { AutoFlush = false };
            string line;
            while ((line = input.ReadLine()) != null)
            {
                if (line.Length == 0) continue;
                string key = "?", err;
                try
                {
                    var req = JsonNode.Parse(line).AsObject();
                    var job = req["job"].AsObject();
                    string o = (string)req["out"];
                    key = (string)job["key"];
                    Directory.CreateDirectory(o);
                    err = Translate(job, o);
                }
                catch (Exception e) { err = $"{e.GetType().Name}: {e.Message.Split('\n')[0]}"; }
                output.Write((err == null ? $"ok {key}" : $"fail {key} {err}") + "\n");
                output.Flush();
            }
            return 0;
        }
        if (args.Length != 2)
        {
            Console.Error.WriteLine("usage: swrc_xlate --serve | swrc_xlate <jobs.json> <outdir>");
            return 2;
        }
        var jobs = JsonNode.Parse(File.ReadAllText(args[0])).AsArray();
        string outDir = args[1];
        Directory.CreateDirectory(outDir);
        int ok = 0, bad = 0;
        foreach (JsonObject job in jobs)
        {
            string err = Translate(job, outDir);
            if (err == null) ok++;
            else { bad++; Console.Error.WriteLine($"{(string)job["key"]}: {err}"); }
        }
        Console.WriteLine($"translated {ok}, failed {bad}");
        return bad == 0 ? 0 : 1;
    }
}
