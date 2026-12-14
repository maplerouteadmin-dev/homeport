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

## Old vs new runtime (`compare_builds.py`)

Before merging a shared runtime change, boot every prepared game on the
old and the new `swrc` and look at the results side by side:

```powershell
python tools/compare_builds.py --old <old swrc.exe> --new <new swrc.exe> --games-root "<Homeport Games folder>"
```

It prints exit code, frame rate and any fatal/crash/stall line per game and
build, and writes `compare_builds/sheet.png` with the frames saved every
`--every` frames (default 600 of 2400) in old | new pairs. Movies caught at
another moment differ; the sheet is for looking.
