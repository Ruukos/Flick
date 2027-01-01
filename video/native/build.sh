#!/bin/bash
# Laedt FFmpeg und dessen Helfer und baut sie klein und statisch nach native/out.
# Braucht mingw-w64, nasm, meson, ninja, cmake und pkg-config. Ohne Angabe wird alles gebaut: native/build.sh [zl dav webp hdr ff media]
set -e
N=$(cd "$(dirname "$0")" && pwd)
H=x86_64-w64-mingw32; D=$N/src; P=$N/out; export PKG_CONFIG_LIBDIR=$P/lib/pkgconfig
O="-Os -ffunction-sections -fdata-sections"; J=-j$(nproc)
get(){ [ -d $D/$1 ] || { mkdir -p $D/$1.tmp; curl -fsSL --retry 3 "$2" | tar xz -C $D/$1.tmp --strip-components=1; mv $D/$1.tmp $D/$1; }; }
G=https://github.com
get ff $G/FFmpeg/FFmpeg/archive/refs/tags/n7.1.1.tar.gz & p1=$!
get zl $G/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz & p2=$!
get dav $G/videolan/dav1d/archive/refs/tags/1.5.1.tar.gz & p3=$!
get nv $G/FFmpeg/nv-codec-headers/archive/refs/tags/n12.2.72.0.tar.gz & p4=$!
get webp $G/webmproject/libwebp/archive/refs/tags/v1.5.0.tar.gz & p6=$!
get amf $G/GPUOpen-LibrariesAndSDKs/AMF/releases/download/v1.4.35/AMF-headers-v1.4.35.tar.gz & p5=$!
for p in $p1 $p2 $p3 $p4 $p5 $p6; do wait $p; done
zl(){ cd $D/zl; make -s -f win32/Makefile.gcc PREFIX=$H- CFLAGS="$O" libz.a $J; mkdir -p $P/lib $P/include; cp libz.a $P/lib; cp zlib.h zconf.h $P/include; }
dav(){ cd $D/dav; printf "[binaries]\nc='$H-gcc'\nar='$H-ar'\nstrip='$H-strip'\nwindres='$H-windres'\nnasm='nasm'\n[host_machine]\nsystem='windows'\ncpu_family='x86_64'\ncpu='x86_64'\nendian='little'\n" > $D/cross.txt
rm -rf b; meson setup b --cross-file $D/cross.txt --prefix=$P --libdir=lib --buildtype=release --default-library=static -Denable_tools=false -Denable_tests=false >/dev/null; ninja -C b install >/dev/null; }
webp(){ cmake -S $D/webp -B $D/webp/b -G Ninja -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_C_COMPILER=$H-gcc -DCMAKE_RC_COMPILER=$H-windres -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=$P -DCMAKE_INSTALL_LIBDIR=lib -DWEBP_BUILD_ANIM_UTILS=OFF -DWEBP_BUILD_CWEBP=OFF -DWEBP_BUILD_DWEBP=OFF -DWEBP_BUILD_GIF2WEBP=OFF -DWEBP_BUILD_IMG2WEBP=OFF -DWEBP_BUILD_VWEBP=OFF -DWEBP_BUILD_WEBPINFO=OFF -DWEBP_BUILD_WEBPMUX=OFF -DWEBP_BUILD_EXTRAS=OFF >/dev/null; ninja -C $D/webp/b install >/dev/null; }
# Nur Beschreibungen der Grafiktreiber von Nvidia und AMD, der Treiber selbst wird erst beim Export gesucht.
hdr(){ make -s -C $D/nv PREFIX=$P install >/dev/null; mkdir -p $P/include/AMF; cp -r $(dirname $(find $D/amf -type d -name core | head -1))/* $P/include/AMF/; }
ff(){ cd $D/ff; grep -q 'AV_PIX_FMT_P010,.*flick' libavcodec/mfenc.c || sed -i 's/(const enum AVPixelFormat\[\]){ AV_PIX_FMT_NV12,  /(const enum AVPixelFormat[]){ AV_PIX_FMT_P010, \/* flick *\/ AV_PIX_FMT_NV12,/' libavcodec/mfenc.c
./configure --prefix=$P --target-os=mingw32 --arch=x86_64 --cross-prefix=$H- --pkg-config=pkg-config --pkg-config-flags=--static --disable-everything --disable-autodetect --disable-programs --disable-doc --disable-avdevice --disable-postproc --disable-network --disable-debug --enable-static --disable-shared --enable-w32threads --enable-zlib --enable-libdav1d --enable-libwebp --enable-filter=palettegen,paletteuse --enable-ffnvcodec --enable-nvenc --enable-amf --enable-mediafoundation --extra-cflags="-I$P/include -ffunction-sections" --extra-ldflags=-L$P/lib --enable-protocol=file \
 --enable-demuxer=matroska,mov,mpegts,mpegps,avi,asf,flv --enable-muxer=mp4,mov,matroska,webm,ipod,mp3,ogg,flac,gif,apng,webp \
 --enable-bsf=aac_adtstoasc,extract_extradata,vp9_superframe,vp9_superframe_split,hevc_mp4toannexb,h264_mp4toannexb \
 --enable-encoder=h264_nvenc,hevc_nvenc,h264_amf,hevc_amf,h264_mf,hevc_mf,mpeg4,aac,gif,apng,libwebp_anim \
 --enable-decoder=h264,hevc,libdav1d,vp8,vp9,mpeg1video,mpeg2video,mpeg4,msmpeg4v1,msmpeg4v2,msmpeg4v3,h263,wmv1,wmv2,wmv3,vc1,mjpeg,prores,dvvideo,flv,ac3,eac3,dca,truehd,mlp,aac,aac_latm,alac,flac,opus,vorbis,mp2float,mp3float,wmav1,wmav2,wmapro,amrnb,amrwb,adpcm_ms,adpcm_ima_wav,adpcm_ima_qt,pcm_u8,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_f32le,pcm_mulaw,pcm_alaw,pcm_bluray,pcm_dvd \
 --enable-parser=h264,hevc,av1,vp8,vp9,mpeg4video,mpegvideo,vc1,h263,mjpeg,ac3,dca,mlp,aac,aac_latm,mpegaudio,flac,opus,vorbis >c.log; make -s $J >/dev/null 2>m.log; make -s install >/dev/null; }
media(){ $H-gcc $O -Wall -I$P/include -c $N/cut.c -o $D/cut.o; rm -f $P/lib/libflickcut.a; $H-ar rcs $P/lib/libflickcut.a $D/cut.o; }
[ $# -gt 0 ] || set -- zl dav webp hdr ff media
for f in "$@"; do $f; echo "$f ok"; done
$H-strip -g $P/lib/*.a
