import base64
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
import time

import numpy as np
from scipy.io.wavfile import write

PCM_RATE = 352800
FORMATS = ("dsf", "dff")
LOWPASS = "aresample=352800:osf=dbl:filter_size=192:cutoff=0.170068"


def run(command, required=True):
    start = time.perf_counter()
    result = subprocess.run([str(x) for x in command], capture_output=True, text=True)
    elapsed = round(time.perf_counter() - start, 3)
    if required and result.returncode:
        raise RuntimeError((command, result.returncode, result.stderr, result.stdout))
    events = [json.loads(x) for x in result.stdout.splitlines() if x.startswith("{")]
    done = next((x for x in reversed(events) if x.get("event") == "done"), {})
    if not done and events:
        done = events[-1]
    return dict(seconds=elapsed, code=result.returncode, stderr=result.stderr.strip(), event=done)


def syncsafe(value):
    return bytes((value >> shift) & 127 for shift in (21, 14, 7, 0))


def tag():
    png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jK2sAAAAASUVORK5CYII=")
    title, art = b"\x03Native DSD fixture", b"\x00image/png\x00\x03\x00" + png
    frames = b"TIT2" + syncsafe(len(title)) + b"\0\0" + title
    frames += b"APIC" + syncsafe(len(art)) + b"\0\0" + art
    return b"ID3\x04\0\0" + syncsafe(len(frames)) + frames


def add_tag(path):
    with path.open("r+b") as f:
        end = f.seek(0, 2)
        data = tag()
        if path.suffix == ".dsf":
            f.write(data)
            f.seek(12)
            f.write(struct.pack("<QQ", end + len(data), end))
        else:
            f.write(b"ID3 " + struct.pack(">Q", len(data)) + data + b"\0" * (len(data) % 2))
            size = f.tell()
            f.seek(4)
            f.write(struct.pack(">Q", size - 12))


def chunks(data, start, end):
    while start + 12 <= end:
        key = data[start:start + 4]
        size = struct.unpack_from(">Q", data, start + 4)[0]
        yield key, start + 12, size
        start += 12 + size + size % 2


def iff_chunk(key, data):
    return key + struct.pack(">Q", len(data)) + data + b"\0" * (len(data) % 2)


def dst_fixture(rate):
    # The shared predictor/probability table and zero residual payload mirror
    # the small alternating-bit DST fixture in tests/dsd_transcode.rs.
    fields = [(0b11111100, 8), (0, 7), (0, 1), (1, 9), (0, 6), (0, 1), (0, 7), (0, 1)]
    header = "".join(f"{value:0{width}b}" for value, width in fields)
    frame = int(header.ljust(48, "0"), 2).to_bytes(6, "big").ljust(256, b"\0")
    stream = iff_chunk(b"FRTE", struct.pack(">IH", 15, 75)) + iff_chunk(b"DSTF", frame) * 15
    props = b"SND " + iff_chunk(b"FS  ", struct.pack(">I", rate))
    props += iff_chunk(b"CHNL", b"\0\x02SLFTSRGT") + iff_chunk(b"CMPR", b"DST ")
    body = b"DSD " + iff_chunk(b"FVER", b"\x01\x05\0\0") + iff_chunk(b"PROP", props)
    return iff_chunk(b"FRM8", body + iff_chunk(b"DST ", stream))


def inspect(path):
    data = path.read_bytes()
    if path.suffix == ".dsf":
        assert data[:4] == b"DSD " and data[80:84] == b"data"
        length, offset = struct.unpack_from("<QQ", data, 12)
        layout, channels, rate, order, samples, block = struct.unpack_from("<IIIIQI", data, 48)
        raw_size = struct.unpack_from("<Q", data, 84)[0] - 12
        assert length == len(data) and raw_size % (block * channels) == 0 and order == 1
        raw = np.frombuffer(data, np.uint8, raw_size, 92).reshape(-1, channels, block)
        packed = raw.transpose(1, 0, 2).reshape(channels, -1)[:, :(samples + 7) // 8]
        return rate, samples, packed, "little", (data[offset:] if offset else b""), layout
    assert data[:4] == b"FRM8" and data[12:16] == b"DSD "
    assert struct.unpack_from(">Q", data, 4)[0] + 12 == len(data)
    entries = {key: (off, size) for key, off, size in chunks(data, 16, len(data))}
    props, size = entries[b"PROP"]
    assert data[props:props + 4] == b"SND "
    for key, off, size in chunks(data, props + 4, props + size):
        if key == b"FS  ":
            rate = struct.unpack_from(">I", data, off)[0]
        if key == b"CHNL":
            channels = struct.unpack_from(">H", data, off)[0]
            layout = data[off + 2:off + size].decode()
        if key == b"CMPR":
            assert data[off:off + 4] == b"DSD "
    off, size = entries[b"DSD "]
    assert size % channels == 0
    packed = np.frombuffer(data, np.uint8, size, off).reshape(-1, channels).T
    tag_off, tag_size = entries.get(b"ID3 ", (0, 0))
    return rate, size // channels * 8, packed, "big", data[tag_off:tag_off + tag_size], layout


def spectrum(channel, rate, start, seconds):
    left = round(rate * start)
    size = round(rate * seconds)
    bits = channel[left:left + size].astype(np.float64) * 2 - 1
    assert len(bits) == size
    power = 2 * (abs(np.fft.rfft(bits)) / size) ** 2
    power[0] /= 2
    power[-1] /= 2
    return power


def db(power):
    return round(10 * np.log10(max(1e-30, float(power))), 2)


def analyze(info):
    rate, samples, packed, order, metadata, layout = info
    bits = np.unpackbits(packed, axis=1, bitorder=order)[:, :samples]
    left, right = [spectrum(x, rate, 0.125, 0.5) for x in bits]
    noise = left[10:10001].sum() - left[500]
    return dict(
        rate=rate, samples=samples, layout=layout, tag_exact=metadata == tag(),
        gain_1k=db(2 * left[500]), gain_17k=db(2 * right[8500]),
        leakage_1k=db(2 * right[500]), leakage_17k=db(2 * left[8500]),
        sinad_1k=db(left[500] / max(1e-30, noise)),
        noise_20_to_50k=db(left[10001:25001].sum()),
        noise_50_to_100k=db(left[25001:50001].sum()),
        tone_60k=db(2 * left[30000]),
        silence_20_to_20k=db(spectrum(bits[0], rate, 0.8, 0.2)[4:4001].sum()),
    )


def emit(**values):
    print(json.dumps(values), flush=True)


def convert(cli, src, dst, rate, gain, required=True):
    suffix = "-" + dst.stem
    result = run([cli, src, "--out-dir", dst.parent, "--suffix", suffix, "--format",
                  dst.suffix[1:], "--rate", rate, "--gain", gain, "--json"], required)
    if result["code"] == 0:
        (dst.parent / (src.stem + suffix + dst.suffix)).rename(dst)
    return result


def main():
    cli, ffmpeg, ffprobe, out = map(Path, sys.argv[1:5])
    out.mkdir()
    # Two seconds plus one frame, with separated stereo tones, ultrasonic energy,
    # a silence section, then a tone above the low target's default input limit.
    t = np.arange(PCM_RATE * 2 + 1) / PCM_RATE
    left = np.where(t < 0.75, 0.18 * np.sin(2*np.pi*1000*t) + 0.10 * np.sin(2*np.pi*60000*t), 0)
    left += np.where(t > 1.25, 0.80 * np.sin(2*np.pi*1000*t), 0)
    right = np.where(t < 0.75, 0.22 * np.sin(2*np.pi*17000*t), 0)
    wav = out / "fixture.wav"
    write(wav, PCM_RATE, np.column_stack([left, right]))
    for source in (128, 256, 512):
        for src_ext in FORMATS:
            src = out / f"src{source}.{src_ext}"
            convert(cli, wav, src, source, -6)
            add_tag(src)
            original = hashlib.sha256(src.read_bytes()).hexdigest()
            emit(mode="source", source=source, container=src_ext, **analyze(inspect(src)))
            pcm = out / f"decoded{source}-{src_ext}.wav"
            decode = run([ffmpeg, "-v", "error", "-xerror", "-i", src, "-map", "0:a:0",
                          "-af", LOWPASS, "-c:a", "pcm_f64le", pcm])
            for target in (r for r in (64, 128, 256) if r < source):
                for dst_ext in FORMATS:
                    direct = out / f"direct{source}-{src_ext}-{target}.{dst_ext}"
                    trial = convert(cli, src, direct, target, 0, required=False)
                    emit(mode="direct", source=source, target=target, pair=src_ext + "/" + dst_ext,
                         **trial, **(analyze(inspect(direct)) if trial["code"] == 0 else {}))
                    dst = out / f"bridge{source}-{src_ext}-{target}.{dst_ext}"
                    test = convert(cli, pcm, dst, target, 0)
                    rate, samples, *_ = inspect(dst)
                    codec = subprocess.check_output([str(ffprobe), "-v", "error", "-select_streams", "a:0",
                        "-show_entries", "stream=codec_name,sample_rate,channels", "-of", "csv=p=0", str(dst)], text=True).strip()
                    assert rate == target * 44100 and codec in (f"dsd_lsbf_planar,{rate//8},2", f"dsd_msbf,{rate//8},2"), codec
                    expected = inspect(src)[1] * target // source
                    emit(mode="bridge", source=source, target=target, pair=src_ext + "/" + dst_ext,
                         decode_seconds=decode["seconds"], delta_bits=samples - expected, probe=codec,
                         **test, **analyze(inspect(dst)))
            assert hashlib.sha256(src.read_bytes()).hexdigest() == original

    for source in (128, 256, 512):
        src = out / f"dst{source}.dff"
        src.write_bytes(dst_fixture(source * 44100))
        pcm = out / f"dst{source}.wav"
        decode = run([ffmpeg, "-v", "error", "-xerror", "-i", src, "-map", "0:a:0",
                      "-af", LOWPASS, "-c:a", "pcm_f64le", pcm], required=False)
        emit(mode="dst_decode", source=source, **decode)
        if decode["code"] == 0:
            dst = out / f"dst{source}-64.dsf"
            result = convert(cli, pcm, dst, 64, -6)
            rate, count, *_ = inspect(dst)
            emit(mode="dst_bridge", source=source, rate=rate, samples=count,
                 delta_bits=count - rate // 5, **result)


if __name__ == "__main__":
    main()
