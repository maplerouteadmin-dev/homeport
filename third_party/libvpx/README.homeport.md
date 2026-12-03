# libvpx (vendored subset)

libvpx v1.15.2 (https://chromium.googlesource.com/webm/libvpx, tag v1.15.2,
commit d168454), the WebM Project's VP8/VP9 codec library, BSD-licensed
(LICENSE, PATENTS, AUTHORS here). Only the decoders: the C files a
`--target=generic-gnu` build compiles (`gen/csrc.txt`) and the headers of
their directories. Built by `crates/swrc-vpx` with the `cc` crate, the same on
Windows (MSVC) and Linux, for the opening movies titles play through
nn::movie.

`gen/` holds what libvpx's configure wrote for that target:

    configure --target=generic-gnu --disable-vp8-encoder --disable-vp9-encoder \
      --disable-examples --disable-tools --disable-docs --disable-unit-tests \
      --disable-webm-io --disable-libyuv --enable-multithread --disable-vp9-highbitdepth

with one change: `HAVE_PTHREAD_H` and `HAVE_UNISTD_H` are 0 on Windows
(libvpx then uses Win32 threads).
