#!/bin/bash
# Laedt FFmpeg, libass und deren Helfer und baut sie klein und statisch nach native/out. Braucht mingw-w64, nasm,
# cmake, ninja und pkg-config. Ohne Angabe wird alles gebaut: native/build.sh [zl ft fb hb ass webp ff media]
set -e
N=$(cd "$(dirname "$0")" && pwd)
H=x86_64-w64-mingw32; D=$N/src; P=$N/out; export PKG_CONFIG_LIBDIR=$P/lib/pkgconfig PKG_CONFIG="pkg-config --static"
O="-Os -ffunction-sections -fdata-sections"; J=-j$(nproc)
get(){ [ -d $D/$1 ] || { mkdir -p $D/$1.tmp; curl -fsSL --retry 3 "$2" | tar x$3 -C $D/$1.tmp --strip-components=1; mv $D/$1.tmp $D/$1; }; }
G=https://github.com
get ff $G/FFmpeg/FFmpeg/archive/refs/tags/n7.1.1.tar.gz z
get ass $G/libass/libass/releases/download/0.17.4/libass-0.17.4.tar.gz z
get ft $G/freetype/freetype/archive/refs/tags/VER-2-13-3.tar.gz z
get hb $G/harfbuzz/harfbuzz/releases/download/11.2.1/harfbuzz-11.2.1.tar.xz J
get fb $G/fribidi/fribidi/releases/download/v1.0.16/fribidi-1.0.16.tar.xz J
get zl $G/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz z
get webp $G/webmproject/libwebp/archive/refs/tags/v1.5.0.tar.gz z
webp(){ cmake -S $D/webp -B $D/webp/b -G Ninja -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_C_COMPILER=$H-gcc -DCMAKE_RC_COMPILER=$H-windres -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_FLAGS="-ffunction-sections -fdata-sections" -DWEBP_BUILD_ANIM_UTILS=OFF -DWEBP_BUILD_CWEBP=OFF -DWEBP_BUILD_DWEBP=OFF -DWEBP_BUILD_GIF2WEBP=OFF -DWEBP_BUILD_IMG2WEBP=OFF -DWEBP_BUILD_VWEBP=OFF -DWEBP_BUILD_WEBPINFO=OFF -DWEBP_BUILD_WEBPMUX=OFF -DWEBP_BUILD_EXTRAS=OFF >/dev/null; ninja -C $D/webp/b webpdecoder webpdemux >/dev/null
cp $D/webp/b/libwebpdecoder.a $D/webp/b/libwebpdemux.a $P/lib; mkdir -p $P/include/webp; cp $D/webp/src/webp/*.h $P/include/webp; }
zl(){ cd $D/zl; make -s -f win32/Makefile.gcc PREFIX=$H- CFLAGS="$O" libz.a $J; mkdir -p $P/lib/pkgconfig $P/include; cp libz.a $P/lib; cp zlib.h zconf.h $P/include
printf "prefix=$P\nName: zlib\nDescription: z\nVersion: 1.3.1\nLibs: -L$P/lib -lz\nCflags: -I$P/include\n" > $P/lib/pkgconfig/zlib.pc; }
ft(){ cd $D/ft; cmake -S . -B b -G Ninja -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_C_COMPILER=$H-gcc -DCMAKE_RC_COMPILER=$H-windres -DCMAKE_BUILD_TYPE=MinSizeRel -DCMAKE_C_FLAGS="-ffunction-sections -fdata-sections" -DCMAKE_INSTALL_PREFIX=$P -DFT_DISABLE_HARFBUZZ=ON -DFT_DISABLE_BROTLI=ON -DFT_DISABLE_PNG=ON -DFT_DISABLE_BZIP2=ON -DFT_DISABLE_ZLIB=ON >/dev/null; ninja -C b install >/dev/null; }
fb(){ cd $D/fb; ./configure -q --host=$H --prefix=$P --disable-shared --enable-static CFLAGS="$O" >/dev/null; make -s $J -C lib install >/dev/null; make -s install-pkgconfigDATA >/dev/null; }
hb(){ mkdir -p $D/hb/b; cd $D/hb/b; $H-g++ -std=c++17 $O -fno-exceptions -fno-rtti -fno-threadsafe-statics -DHB_NO_MT -c ../src/harfbuzz.cc -o hb.o; $H-ar rcs $P/lib/libharfbuzz.a hb.o; mkdir -p $P/include/harfbuzz; cp ../src/hb*.h $P/include/harfbuzz
printf "prefix=$P\nName: harfbuzz\nDescription: h\nVersion: 11.2.1\nLibs: -L$P/lib -lharfbuzz\nCflags: -I$P/include/harfbuzz\n" > $P/lib/pkgconfig/harfbuzz.pc; }
ass(){ cd $D/ass; ./configure -q --host=$H --prefix=$P --disable-shared --enable-static --disable-fontconfig --enable-directwrite --disable-libunibreak --enable-asm CFLAGS="-O2 -ffunction-sections -fdata-sections -DFRIBIDI_LIB_STATIC" >/dev/null; make -s $J install >/dev/null; }
ff(){ cd $D/ff; ./configure --prefix=$P --target-os=mingw32 --arch=x86_64 --cross-prefix=$H- --pkg-config=pkg-config --disable-everything --disable-autodetect --disable-programs --disable-doc --disable-avdevice --disable-avfilter --disable-swscale --disable-postproc --disable-network --disable-debug --enable-small --enable-static --disable-shared --enable-w32threads --enable-zlib --extra-cflags="-I$P/include -ffunction-sections" --extra-ldflags=-L$P/lib --enable-protocol=file --enable-demuxer=matroska,mov,mpegts,avi --enable-parser=ac3,dca,mlp,aac,aac_latm,mpegaudio,flac,opus,vorbis --enable-decoder=ac3,eac3,dca,truehd,mlp,aac,aac_latm,alac,flac,opus,vorbis,mp2float,mp3float,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_f32le,pcm_bluray,ass,ssa,subrip,srt,text,webvtt,movtext,pgssub,dvdsub >c.log; make -s $J >/dev/null 2>m.log; make -s install >/dev/null; }
media(){ $H-gcc $O -Wall -I$P/include -c $N/media.c -o $D/media.o; rm -f $P/lib/libflickmedia.a; $H-ar rcs $P/lib/libflickmedia.a $D/media.o; }
[ $# -gt 0 ] || set -- zl ft fb hb ass webp ff media
for f in "$@"; do $f; echo "$f ok"; done
$H-strip -g $P/lib/*.a
