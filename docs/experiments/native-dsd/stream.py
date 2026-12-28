"""Windows research bridge for stereo DSF with the 0.4.2 C API."""
import ctypes as c
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time

import numpy as np

from measure import LOWPASS, emit
from patched import Memory
from real import compare_window, header, sha


class Settings(c.Structure):
    _fields_ = [(key, c.c_uint32) for key in ("struct_size", "output", "order", "cutoff")] + [
        ("gain_db", c.c_double), ("input_limit", c.c_double)
    ] + [(key, c.c_uint32) for key in ("dither", "threads", "no_overwrite", "band", "filter", "modulator")] + [
        ("modulator_name", c.c_char * 32),
    ]


class Counters(c.Structure):
    _fields_ = [(key, c.c_uint64) for key in ("limited", "clipped", "resets")]


pcm_ptr = c.POINTER(c.c_double)
callback_type = c.CFUNCTYPE(c.c_int32, c.c_void_p, c.POINTER(c.c_void_p), c.c_uint32, c.c_size_t)
bit_reverse = bytes(int(f"{byte:08b}"[::-1], 2) for byte in range(256))


def convert_stream(ffmpeg, dll, src, dst, target, gain, length=None):
    def bind(name, args, result=c.c_int32):
        func = getattr(dll, "dsdup_" + name)
        func.argtypes = args
        func.restype = result
        return func

    def check(code):
        if code:
            raise RuntimeError(error().decode())

    error = bind("last_error", [], c.c_char_p)
    init = bind("settings_init_sized", [c.POINTER(Settings), c.c_size_t, c.c_uint32])
    new = bind("stream_new", [c.POINTER(Settings), c.c_uint32, c.c_uint32, c.c_uint32,
                             callback_type, c.c_void_p, c.POINTER(c.c_void_p)])
    push = bind("stream_push_pcm", [c.c_void_p, c.POINTER(pcm_ptr), c.c_size_t])
    finish = bind("stream_finish", [c.c_void_p, c.POINTER(c.c_uint64)])
    get_counters = bind("stream_counters", [c.c_void_p, c.c_uint32, c.POINTER(Counters)])
    free = bind("stream_free", [c.c_void_p], None)
    settings = Settings()
    assert c.sizeof(settings) == 88
    check(init(c.byref(settings), c.sizeof(settings), target))
    settings.gain_db = gain
    options = ["-t", str(length)] if length else []
    args = [str(ffmpeg), "-v", "error", "-xerror", "-i", str(src), "-map", "0:a:0",
            "-af", LOWPASS, *options, "-c:a", "pcm_f64le", "-f", "f64le", "pipe:1"]
    streams = [bytearray(), bytearray()]
    start = time.perf_counter()
    peak = 0

    def rss(handle):
        mem = Memory()
        mem.size = c.sizeof(mem)
        assert c.windll.psapi.GetProcessMemoryInfo(c.c_void_p(handle), c.byref(mem), mem.size)
        return mem.peak

    dst.parent.mkdir(exist_ok=True)
    with dst.open("xb") as output, tempfile.TemporaryFile() as errors:
        output.write(bytes(92))

        @callback_type
        def callback(_, pointers, channels, size):
            try:
                assert channels == 2
                for index, stream in enumerate(streams):
                    stream.extend(c.string_at(pointers[index], size).translate(bit_reverse))
                while len(streams[0]) >= 4096:
                    for stream in streams:
                        output.write(stream[:4096])
                        del stream[:4096]
                return 0
            except (OSError, AssertionError):
                return -1

        handle = c.c_void_p()
        check(new(c.byref(settings), 1, 352800, 2, callback, None, c.byref(handle)))
        try:
            with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=errors) as decoder:
                try:
                    while chunk := decoder.stdout.read(4096 * 16):
                        frames = np.frombuffer(chunk, dtype="<f8").reshape(-1, 2).T.copy()
                        ptrs = (pcm_ptr * 2)(*(row.ctypes.data_as(pcm_ptr) for row in frames))
                        check(push(handle, ptrs, frames.shape[1]))
                        peak = max(peak, rss(int(decoder._handle)))
                except BaseException:
                    decoder.kill()
                    raise
                if decoder.wait():
                    errors.seek(0)
                    raise RuntimeError(errors.read().decode(errors="replace"))
            bits = c.c_uint64()
            check(finish(handle, c.byref(bits)))
            summary = []
            for index in range(2):
                counters = Counters()
                check(get_counters(handle, index, c.byref(counters)))
                summary.append({key: getattr(counters, key) for key, _ in counters._fields_})
        finally:
            free(handle)
        if streams[0]:
            for stream in streams:
                output.write(stream.ljust(4096, b"\0"))
        end = output.tell()
        # Copy a bounded, complete source ID3 block for a full-length DSF result.
        # This scratch harness only accepts the supplied stereo DSF tracks.
        tag_offset = 0
        if length is None:
            with src.open("rb") as original:
                original.seek(20)
                offset, = struct.unpack("<Q", original.read(8))
                if offset:
                    assert 92 <= offset < src.stat().st_size
                    original.seek(offset)
                    tag = original.read(16 * 2**20 + 1)
                    assert tag.startswith(b"ID3") and len(tag) <= 16 * 2**20
                    tag_offset = end
                    output.write(tag)
        size = output.tell()
        output.seek(0)
        output.write(struct.pack("<4sQQQ4sQIIIIIIQII4sQ", b"DSD ", 28, size, tag_offset,
                                 b"fmt ", 52, 1, 0, 2, 2, target * 44100, 1,
                                 bits.value, 4096, 0, b"data", end - 80))
    process_handle = c.windll.kernel32.GetCurrentProcess
    process_handle.restype = c.c_void_p
    emit(mode="capi_stream", target=target, length=length, seconds=round(time.perf_counter() - start, 3),
         decoder_peak_mib=round(peak / 2**20, 1), helper_peak_mib=round(rss(process_handle()) / 2**20, 1),
         bits=bits.value, counters=summary, tag_bytes=size - end)


if __name__ == "__main__":
    ffmpeg, lib, src, dst = map(Path, sys.argv[1:5])
    target = int(sys.argv[5])
    gain = float(sys.argv[6])
    length = int(sys.argv[7]) if len(sys.argv) > 7 else None
    with src.open("rb") as original:
        dsf_header = original.read(92)
    assert dsf_header[:4] == b"DSD " and struct.unpack_from("<I", dsf_header, 52)[0] == 2
    assert dst.suffix.lower() == ".dsf" and target in (64, 128, 256)
    source_rate, source_count, _, _ = header(src)
    assert target * 44100 < source_rate and src.resolve() != dst.resolve()
    before = sha(src) if not length else None
    convert_stream(ffmpeg, c.CDLL(str(lib)), src, dst, target, gain, length)
    output_rate, output_count, tag_bytes, apic = header(dst)
    expected = length * output_rate if length else source_count * output_rate // source_rate
    emit(mode="capi_verify", delta_bits=output_count - expected, tag_bytes=tag_bytes, apic=apic)
    if before:
        assert before == sha(src)
        if tag_bytes:
            def tag_bytes_from(path):
                with path.open("rb") as f:
                    f.seek(20)
                    offset, = struct.unpack("<Q", f.read(8))
                    f.seek(offset)
                    return f.read(tag_bytes + 1)

            assert tag_bytes_from(dst) == tag_bytes_from(src)
        if source_count >= 8 * source_rate:
            compare_window(ffmpeg, src, dst)
