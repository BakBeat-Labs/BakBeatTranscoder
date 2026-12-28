import hashlib
from pathlib import Path
import struct
import subprocess
import sys

import numpy as np
from scipy.fft import irfft, rfft, rfftfreq
from scipy.optimize import minimize_scalar
from scipy.signal import correlate, correlation_lags

from measure import LOWPASS, convert, emit, run


def header(path):
    with path.open("rb") as f:
        head = f.read(92)
        size, offset = struct.unpack_from("<QQ", head, 12)
        rate, _, count = struct.unpack_from("<IIQ", head, 56)
        if offset:
            f.seek(offset)
        tag = f.read(size - offset) if offset else b""
        return rate, count, len(tag), b"APIC" in tag


def sha(path):
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def compare_window(ffmpeg, src, dst):
    def decode(path):
        return np.frombuffer(subprocess.check_output(
            [str(ffmpeg), "-v", "error", "-xerror", "-i", str(path), "-map", "0:a:0", "-af",
             "aresample=88200:osf=dbl:filter_size=192:cutoff=0.45351474", "-t", "8",
             "-c:a", "pcm_f64le", "-f", "f64le", "pipe:1"]),
            dtype="<f8").reshape(-1, 2)[88200:7 * 88200]

    reference, converted = decode(src), decode(dst)
    for channel, (a, b) in enumerate(zip(reference.T, converted.T)):
        size = len(a)
        lag = correlation_lags(size, size)[np.argmax(correlate(a, b))]
        transform, frequencies = rfft(b), rfftfreq(size)

        def fit(offset):
            aligned = irfft(transform * np.exp(-2j * np.pi * frequencies * offset), n=size)
            candidate, expected = aligned[1024:-1024], a[1024:-1024]
            gain = np.dot(expected, candidate) / np.dot(candidate, candidate)
            relative_error = np.linalg.norm(expected - gain * candidate) / np.linalg.norm(expected)
            return relative_error, gain

        best = minimize_scalar(lambda offset: fit(offset)[0], bounds=(lag - 1, lag + 1), method="bounded")
        residual, gain = fit(best.x)
        emit(mode="waveform", channel=channel, offset_frames=best.x,
             compensate_db=20 * np.log10(gain), residual_db=20 * np.log10(residual))


def main():
    cli, ffmpeg, ffprobe, out, source_root = map(Path, sys.argv[1:6])
    out.mkdir()
    for source in (128, 256, 512):
        src, = (source_root / f"DSD {source} - 2ch").glob("02*.dsf")
        before = sha(src)
        rate, bits, tag_len, apic = header(src)
        assert rate == source * 44100
        pcm = out / f"track-{source}.wav"
        decode = run([ffmpeg, "-v", "error", "-xerror", "-i", src, "-map", "0:a:0",
                      "-af", LOWPASS, "-c:a", "pcm_f64le", pcm])
        emit(mode="real_source", source=source, bits=bits, duration=bits / rate,
             tag_bytes=tag_len, apic=apic, decode_seconds=decode["seconds"], pcm_bytes=pcm.stat().st_size)
        for target in (r for r in (64, 128, 256) if r < source):
            dst = out / f"track-{source}-{target}.dsf"
            result = convert(cli, pcm, dst, target, -6)
            out_rate, out_bits, out_tag_len, out_apic = header(dst)
            assert out_rate == target * 44100
            codec = subprocess.check_output([str(ffprobe), "-v", "error", "-select_streams", "a:0",
                "-show_entries", "stream=codec_name,channels,channel_layout", "-of", "csv=p=0", str(dst)],
                text=True).strip()
            emit(mode="real", source=source, target=target, seconds=result["seconds"],
                 duration=out_bits / out_rate, delta_bits=out_bits - bits * target // source,
                 tag_bytes=out_tag_len, apic=out_apic, codec=codec,
                 counters={k: result["event"][k] for k in ("limited", "clipped", "resets", "clamped")})
        assert sha(src) == before
        pcm.unlink()


if __name__ == "__main__":
    main()
