import ctypes as c
from ctypes import wintypes as w
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import time

import numpy as np
from scipy.io.wavfile import write

from measure import LOWPASS, analyze, emit, inspect, run, spectrum, db


class Memory(c.Structure):
    _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
        (key, c.c_size_t) for key in ("peak", "current", "peak_paged", "paged",
                                      "peak_nonpaged", "nonpaged", "pagefile", "peak_pagefile")
    ]


def benchmark(command):
    get_memory = c.windll.psapi.GetProcessMemoryInfo
    get_memory.argtypes = (w.HANDLE, c.POINTER(Memory), w.DWORD)
    start = time.perf_counter()
    peak = 0
    with subprocess.Popen([str(x) for x in command], stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL) as child:
        while True:
            mem = Memory()
            mem.size = c.sizeof(mem)
            if get_memory(int(child._handle), c.byref(mem), mem.size):
                peak = max(peak, mem.peak)
            if child.poll() is not None:
                break
            time.sleep(0.02)
        if child.returncode or not peak:
            raise RuntimeError((command, child.returncode, peak))
    return round(time.perf_counter() - start, 3), round(peak / 2**20, 1)


def command(ffmpeg, src, dst, rate, gain=0, extras=(), resample=LOWPASS):
    af = ["-af", resample] if resample else []
    return [ffmpeg, "-v", "error", "-xerror", "-i", src, "-map", "0:a:0", *af,
            "-c:a", "libdsdupsample", "-dsd_rate", rate, "-gain", gain, *extras, dst]


def main():
    ffmpeg, ffprobe, fixtures, out = map(Path, sys.argv[1:5])
    out.mkdir()
    for source in (128, 256, 512):
        for ext in ("dsf", "dff"):
            src = fixtures / f"src{source}.{ext}"
            for target in (r for r in (64, 128, 256) if r < source):
                dst = out / f"{source}-{ext}-{target}.dsf"
                elapsed, rss = benchmark(command(ffmpeg, src, dst, target))
                rate, bits, _, _, tag, _ = inspect(dst)
                assert rate == target * 44100
                emit(mode="patched", source=source, target=target, ext=ext, seconds=elapsed,
                     rss=rss, title=b"TIT2" in tag, apic=b"APIC" in tag,
                     delta_bits=bits - inspect(src)[1] * target // source, **analyze(inspect(dst)))

    src = fixtures / "src512.dsf"
    odd = out / "odd.dsf"
    shutil.copyfile(src, odd)
    with odd.open("r+b") as f:
        f.seek(64)
        original, = struct.unpack("<Q", f.read(8))
        f.seek(64)
        f.write(struct.pack("<Q", original - 5))
    odd_out = out / "odd-out.dsf"
    run(command(ffmpeg, odd, odd_out, 64))
    emit(mode="odd", input_count=original - 5, expected=(original - 5) // 8,
         output_count=inspect(odd_out)[1])
    explicit_art = out / "explicit-apic.dsf"
    cmd = command(ffmpeg, src, explicit_art, 64)
    cmd[cmd.index("-map") + 1:cmd.index("-map") + 2] = ["0:a:0", "-map", "0:v:0"]
    emit(mode="artwork", **run(cmd, required=False))

    probe = subprocess.check_output([str(ffprobe), "-v", "error", "-show_streams", "-of", "json",
                                     str(out / "512-dsf-64.dsf")], text=True)
    assert '"codec_name": "dsd_lsbf_planar"' in probe

    markers = [601, 809, 1009, 61, 1301, 1601]
    t = np.arange(352800) / 352800
    samples = np.column_stack([0.10 * np.sin(2*np.pi*freq*t) for freq in markers])
    multi_wav = out / "multi.wav"
    write(multi_wav, 352800, samples)
    multi = out / "multi.dsf"
    run(command(ffmpeg, multi_wav, multi, 256, extras=["-ch_layout", "5.1"], resample=None))
    multi_dst = out / "multi-128.dsf"
    run(command(ffmpeg, multi, multi_dst, 128))
    rate, _, packed, bit_order, _, layout = inspect(multi_dst)
    powers = [spectrum(x, rate, 0.25, 0.5) for x in np.unpackbits(packed, axis=1, bitorder=bit_order)]
    # The half-second window bins are exact for even frequencies, use nearby bins here.
    level = [[db(p[(freq//2)-2:(freq//2)+4].sum()) for freq in markers] for p in powers]
    assert all(row.index(max(row)) == index for index, row in enumerate(level))
    emit(mode="surround", layout=layout, marker_db=level)

    if len(sys.argv) > 5:
        src, = (Path(sys.argv[5]) / "DSD 512 - 2ch").glob("02*.dsf")
        from real import header, sha

        before = sha(src)
        src_rate, count, _, _ = header(src)
        for length in (5, None):
            dst = out / f"real-{length}.dsf"
            extras = ("-t", length) if length else ()
            elapsed, rss = benchmark(command(ffmpeg, src, dst, 64, -6, extras))
            rate, bits, tag_len, apic = header(dst)
            emit(mode="patched_real", length=length, seconds=elapsed, rss=rss,
                 source_duration=count / src_rate, duration=bits / rate,
                 delta_bits=bits - (length * rate if length else count // 8),
                 tag_bytes=tag_len, apic=apic)
        cmd = command(ffmpeg, src, out / "real-apic-attempt.dsf", 64, -6, ("-t", 0.1))
        map_index = cmd.index("-map")
        cmd[map_index + 2:map_index + 2] = ["-map", "0:v:0", "-c:v", "copy"]
        emit(mode="real_artwork", **run(cmd, required=False))
        assert sha(src) == before


if __name__ == "__main__":
    main()
