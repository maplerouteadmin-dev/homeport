# Tools

## Shader translator (`xlate/`)

`swrc_xlate` turns Maxwell shader code (NVN programs) into SPIR-V for the Vulkan
back end, with Ryujinx's shader translator. Build it with the .NET 10 SDK:

```powershell
dotnet build tools/xlate -c Release -o target/xlate
```

`tools/nuget.config` points the build at nuget.org for the translator's package
dependencies, whatever the machine's global NuGet sources are.

Sources and licences:

- `vendor/ryujinx/`: the parts of Ryujinx 1.3.2 the translator needs
  (`Ryujinx.Graphics.Shader`, `Spv.Generator`, `Ryujinx.Common`), MIT
  (`vendor/ryujinx/LICENSE.txt`), as vendored by totk-pc-recomp
  (github.com/valentderah/totk-pc-recomp, commit 889da4e).
- `xlate/patches/`: totk-pc-recomp's general translator fixes (MIT), applied to
  `vendor/ryujinx`; its TotK-specific patches are not included.
- `xlate/Program.cs`: adapted from totk-pc-recomp's `tools/xlate` (MIT,
  `xlate/LICENSE.totk-pc-recomp`).
