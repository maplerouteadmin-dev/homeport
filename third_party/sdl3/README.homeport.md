# SDL 3 in Homeport for Windows

The Windows package ships `SDL3.dll` beside `swrc.exe`. swrc loads it at run
time (crates/swrc-runtime/src/gyro.rs) to read motion sensors of PC
controllers (DualShock 4, DualSense, Switch Pro Controller) for the Super
Mario Galaxy star pointer. Without it, everything else works as before.

- Version: SDL 3.4.22, the official prebuilt `SDL3-3.4.22-win32-x64.zip`
  from https://github.com/libsdl-org/SDL/releases/tag/release-3.4.22,
  unmodified.
- SHA-256 of the zip: `274a51d063f1e66dc4a529af80e52e5f9de382be3f045b84f0560d76b277f417`
  (GitHub's published digest).
- SHA-256 of `SDL3.dll`: `6cffcf8abea2d0368ac7685e1e9bdf02a4f8d02bc33f623801f5898de70c9aa1`
  (tools/package.ps1 refuses any other file).
- Licence: zlib ([LICENSE.txt](LICENSE.txt)); the text is also in the
  package's THIRD-PARTY-NOTICES.txt.

The DLL itself isn't kept in the repository. For a release build, extract it
from the zip above and set `HOMEPORT_SDL3_DLL` (tools/release/local.env) to
its path.
