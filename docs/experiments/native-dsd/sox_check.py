from pathlib import Path
import sys

from measure import FORMATS, analyze, emit, inspect, run
from patched import benchmark
from real import header, sha


def command(sox, src, dst, target):
    return [sox, "-V2", src, dst, "rate", "-v", 88200, "rate", "-v", target * 44100,
            "sdm", "-f", "sdm-6"]


if __name__ == "__main__":
    sox, fixtures, out = map(Path, sys.argv[1:4])
    out.mkdir()
    for source in (128, 256, 512):
        for src_ext in FORMATS:
            src = fixtures / f"src{source}.{src_ext}"
            for target in (rate for rate in (64, 128, 256) if rate < source):
                for dst_ext in FORMATS:
                    dst = out / f"{source}-{src_ext}-{target}.{dst_ext}"
                    result = run(command(sox, src, dst, target), required=False)
                    if result["code"] == 0:
                        info = inspect(dst)
                        assert info[0] == target * 44100
                        delta = info[1] - inspect(src)[1] * target // source
                        measurements = dict(delta_bits=delta, **analyze(info))
                    else:
                        measurements = {}
                    emit(source=source, target=target, pair=src_ext + "/" + dst_ext,
                         **result, **measurements)
    if len(sys.argv) == 5:
        track, = (Path(sys.argv[4]) / "DSD 512 - 2ch").glob("02*.dsf")
        before = sha(track)
        dst = out / "real-512-64.dsf"
        elapsed, rss = benchmark(command(sox, track, dst, 64))
        rate, bits, tag_len, apic = header(dst)
        assert rate == 2822400 and sha(track) == before
        emit(mode="sox_real", seconds=elapsed, rss=rss, duration=bits / rate,
             delta_bits=bits - header(track)[1] // 8, tag_bytes=tag_len, apic=apic)
