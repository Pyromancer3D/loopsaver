#!/bin/sh
# Builds the static, cut-down FFmpeg and dav1d that Loopsaver links in.
# Needs: a C compiler, make, nasm, meson, ninja, pkg-config, curl.
#   ./build-deps.sh          for Linux, into ./deps
#   ./build-deps.sh windows  for Windows, into ./deps-windows (needs mingw-w64)
# Then: LOOPSAVER_DEPS=$PWD/deps cargo build --release
set -eu
top=$PWD
if [ "${1:-}" = windows ]; then
    out="$top/deps-windows"; work=build-windows
else
    out="$top/deps"; work=build
fi
mkdir -p "$work" "$out"; cd "$work"
[ -d dav1d-1.5.1 ] || curl -fL https://github.com/videolan/dav1d/archive/refs/tags/1.5.1.tar.gz | tar xz
[ -d FFmpeg-n7.1.1 ] || curl -fL https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n7.1.1.tar.gz | tar xz
set -- --default-library=static --buildtype=release -Denable_tools=false -Denable_tests=false \
    --prefix="$out" --libdir=lib
if [ "$work" = build-windows ]; then
    # dav1d's own cross file, minus its use of Wine to run test programs.
    grep -v exe_wrapper dav1d-1.5.1/package/crossfiles/x86_64-w64-mingw32.meson > cross.meson
    set -- "$@" --cross-file "$PWD/cross.meson"
fi
(cd dav1d-1.5.1 && meson setup bld "$@" && ninja -C bld install)
set --
if [ "$work" = build-windows ]; then
    set -- --enable-cross-compile --target-os=mingw32 --arch=x86_64 --cross-prefix=x86_64-w64-mingw32- \
        --pkg-config=pkg-config --enable-w32threads
else
    set -- --enable-pthreads
fi
cd FFmpeg-n7.1.1
PKG_CONFIG_LIBDIR="$out/lib/pkgconfig" ./configure --prefix="$out" --pkg-config-flags=--static "$@" \
    --disable-everything --disable-autodetect --disable-programs --disable-doc --disable-network \
    --disable-avdevice --disable-avfilter --disable-swresample --disable-postproc --disable-debug \
    --enable-libdav1d --enable-pic --enable-static --disable-shared \
    --enable-protocol=file --enable-demuxer=mov,gif,matroska \
    --enable-decoder=h264,hevc,vp8,vp9,mpeg4,mjpeg,gif,libdav1d \
    --enable-parser=h264,hevc,vp8,vp9,mpeg4video,mjpeg,gif,av1 \
    --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,vp9_superframe_split,av1_frame_split
make -j"$(nproc)" install
