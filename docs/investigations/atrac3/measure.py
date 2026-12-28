#!/usr/bin/env python3
"""Isolated LP2/LP4 comparison. Use the four explicit BBT tool overrides."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import statistics
import struct
import subprocess
import sys
import time
import wave

import numpy as np

RATE = 44100
FRAME = 1024
TOOLS = {}


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def wav_write(path, pcm):
    with wave.open(str(path), "wb") as output:
        output.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
        output.writeframes(pcm.tobytes())


def quantize(left, right):
    return np.rint(np.clip(np.column_stack((left, right)), -1, 32767/32768) * 32768).astype("<i2")


def fixtures():
    rng = np.random.default_rng(243)
    tau = 2 * np.pi
    t = np.arange(RATE * 4 + 137) / RATE
    sweep = np.sin(tau * 100 * np.expm1(1.24 * t) / 1.24)
    yield "sweep", quantize(0.65 * sweep, 0.5 * np.sin(tau * 150 * np.expm1(1.16 * t) / 1.16))
    yield "stereo_tones", quantize(0.5 * np.sin(tau * 997 * t) + 0.08 * np.sin(tau * 13300 * t),
                                  0.55 * np.sin(tau * 1709 * t))
    # Synthetic dense program surrogate with harmonic, modulated and percussive content.
    envelope = np.exp(-4 * (t % 0.41))
    bass = 0.38 * envelope * np.sin(tau * 103 * t + 0.55 * np.sin(tau * 3.2 * t))
    harmonics = sum(np.sin(tau * 223 * k * t) / k for k in range(1, 12))
    pad = 0.13 * harmonics * (0.6 + 0.4 * np.sin(tau * 1.3 * t))
    percussion = 0.21 * rng.uniform(-1, 1, len(t)) * np.exp(-50 * (t % 0.173))
    yield "dense_mix", quantize(bass + pad + percussion,
                                0.85 * bass + 0.75 * np.roll(pad, 113) - percussion)
    # Vowel-like voiced harmonics and shaped unvoiced bursts in a stereo room surrogate.
    phase = tau * (122 * t + 0.7 * np.sin(tau * 2.8 * t))
    mouth = t % 0.43
    vowel = np.zeros_like(t)
    for k in range(1, 42):
        hz = 122 * k
        weight = (np.exp(-((hz - 620) / 210)**2)
                  + 0.65 * np.exp(-((hz - 1410) / 260)**2)
                  + 0.35 * np.exp(-((hz - 2660) / 380)**2))
        vowel += weight * np.sin(k * phase) / k
    voice = np.sin(np.pi * np.minimum(mouth / 0.30, 1))**2 * vowel
    air = np.diff(rng.uniform(-1, 1, len(t) + 1)) * 0.13 * np.exp(-((mouth - 0.33) / 0.025)**2)
    voice += air
    yield "speech_like", quantize(voice, 0.9 * voice + 0.12 * np.roll(voice, 241))
    for length in (1, 69, 512, 955, 1024, 1025, 2048, 6144, 6145, 16384, 16453, 16999, 17407):
        t = np.arange(length) / RATE
        noise = rng.uniform(-1, 1, length)
        # Nonzero from the first to the final sample, with short edge bursts.
        edge = 0.22 * (np.exp(-np.arange(length) / 20) + np.exp(-np.arange(length)[::-1] / 20))
        left = 0.28 * np.cos(tau * 2127 * t) + (0.14 + edge) * noise
        right = 0.26 * np.cos(tau * 3287 * t) - (0.14 + edge) * noise
        yield f"edge_{length}", quantize(left, right)
    for length in (16384, 16453, 16999, 17407, 17408, 18000, 19455):
        # Band-limited, seeded aperiodic signal across the entire file. This
        # avoids pitch-period aliases in the correlation and tests EOF residue.
        taps = np.sinc(np.arange(-30, 31) * (2 * 5200 / RATE)) * np.hanning(61)
        taps /= taps.sum()
        stereo = [np.convolve(rng.uniform(-1, 1, length), taps, mode="same") for _ in range(2)]
        yield f"markers_{length}", quantize(stereo[0], stereo[1])
    transients = np.zeros((RATE + 615, 2), dtype="<i2")
    for i in (0, 127, 1023, 1024, 4619, 20000, len(transients) - 96, len(transients) - 1):
        transients[i] = (24576, -18522)
    yield "impulses", transients
    yield "silence", np.zeros((44101, 2), dtype="<i2")


def riff(path):
    data = path.read_bytes()
    assert data[:4] == b"RIFF" and data[8:12] == b"WAVE"
    assert struct.unpack_from("<I", data, 4)[0] + 8 == len(data)
    chunks = {}
    offset = 12
    while offset < len(data):
        chunk, size = struct.unpack_from("<4sI", data, offset)
        offset += 8
        assert offset + size <= len(data)
        chunks[chunk] = data[offset:offset + size]
        offset += size + (size % 2)
    fmt, fact, payload = (chunks[key] for key in (b"fmt ", b"fact", b"data"))
    codec, channels, rate, avg, block = struct.unpack_from("<HHIIH", fmt)
    assert (codec, channels, rate) == (0x270, 2, RATE)
    return payload, {
        "overhead_bytes": len(data) - len(payload), "block_bytes": block,
        "riff_avg_bytes_per_s": avg, "fact": list(struct.unpack(f"<{len(fact)//4}I", fact)),
    }


def decode(path):
    decoded = run(TOOLS["ffmpeg"], "-v", "error", "-xerror", "-i", path,
                  "-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "f32le", "-",
                  capture_output=True).stdout
    return np.frombuffer(decoded, dtype="<f4").reshape(-1, 2)


def sony_style_decode(path, candidate, work):
    output = work / (path.name + ".sony-style.wav")
    run(candidate, "-d", path, output, capture_output=True)
    with wave.open(str(output), "rb") as wav:
        assert (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()) == (RATE, 2, 2)
        return np.frombuffer(wav.readframes(wav.getnframes()), dtype="<i2").reshape(-1, 2) / 32768


def rms(values):
    return float(np.sqrt(np.mean(np.square(values)))) if values.size else None


def db_ratio(signal, error):
    return 20 * math.log10(signal / error) if signal and error else None


def measure_pcm(pcm, decoded, alignment=None, limit=None):
    source = pcm.astype(np.float64) / 32768
    decoded = decoded.astype(np.float64)
    result = {"samples": len(decoded), "seconds": len(decoded) / RATE,
              "peak": float(np.max(np.abs(decoded), initial=0)),
              "rms": rms(decoded),
              "over_16bit_full_scale": int(np.count_nonzero(np.abs(decoded) >= 1))}
    if not np.any(source) or not len(decoded):
        return result
    if alignment is None:
        # Linear FFT cross-correlation on both channels, bounded to +/- 4096 samples.
        size = 1 << (len(source) + len(decoded) - 1).bit_length()
        cross = np.fft.irfft(np.sum(np.fft.rfft(decoded, n=size, axis=0) *
                                   np.conj(np.fft.rfft(source, n=size, axis=0)), axis=1), n=size)
        lags = np.arange(-min(4096, len(source)-1), min(4096, len(decoded)-1)+1)
        alignment = int(lags[np.argmax(cross[lags % size])])
    head = max(0, -alignment)
    end = max(head, min(len(source), len(decoded) - alignment))
    result.update(lag=alignment, missing_head_samples=head, missing_tail_samples=len(source)-end)
    for label, first, last in (("overlap", head, end),
                               ("common", head, min(end, limit) if limit is not None else end),
                               ("head256", head, min(end, 256)),
                               ("tail256", max(head, len(source)-256), end)):
        if first < last:
            x = source[first:last]
            y = decoded[first + alignment:last + alignment]
            signal, output, error = rms(x), rms(y), rms(x-y)
            result[label] = dict(samples=last-first, snr_db=db_ratio(signal, error),
                                 error_rms=error, output_rms=output, level_delta_db=db_ratio(output, signal),
                                 correlation=float(np.mean(x*y)/(signal*output)) if signal and output else None,
                                 over_16bit_full_scale=int(np.count_nonzero(np.abs(y) >= 1)))
    return result


def probe(path, block):
    info = json.loads(run(TOOLS["ffprobe"], "-v", "error", "-count_packets",
                          "-show_streams", "-show_format", "-of", "json",
                          path, capture_output=True).stdout)
    stream = info["streams"][0]
    assert (stream["codec_name"], stream["sample_rate"], stream["channels"]) == ("atrac3", str(RATE), 2)
    return {**{k: stream.get(k) for k in ("duration", "bit_rate", "nb_read_packets")},
            "format": info["format"]["format_name"], "file_bytes": path.stat().st_size,
            "payload_bps": block * 8 * RATE / FRAME}


def bench(command, pcm_stdin=None):
    with open(pcm_stdin or os.devnull, "rb") as input_file:
        start = time.perf_counter()
        with subprocess.Popen(command, stdin=input_file, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL) as child:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        elapsed = time.perf_counter() - start
    if child.returncode:
        raise subprocess.CalledProcessError(child.returncode, command)
    rss = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return {"seconds": elapsed, "rss_bytes": rss}


def commands(candidate, kbps, source, destination, container):
    if container == "kai":
        return [candidate, "-e", "-br", str(kbps), source, destination]
    bitrate = ["--bitrate", "64"] if kbps == 66 else []
    wrapper = [] if container == "oma" else ["--container", container]
    return [TOOLS["atracdenc"], "-e", "atrac3", *bitrate, *wrapper, "-i", source, "-o", destination]


def try_decode(path):
    try:
        return decode(path), None
    except subprocess.CalledProcessError as error:
        return None, error.stderr.decode().strip()


def compare(work, name, pcm, candidate, stream, kbps):
    wav = work / f"{name}.wav"
    base = work / f"{name}-{kbps}"
    atrac = {kind: base.with_suffix(ext) for kind, ext in
             (("kai", ".kai.at3"), ("riff", ".pinned.at3"), ("oma", ".oma"), ("raw", ".raw"))}
    for kind, path in atrac.items():
        run(*commands(candidate, kbps, wav, path, kind), capture_output=True)

    kai, kai_header = riff(atrac["kai"])
    pinned, pinned_header = riff(atrac["riff"])
    oma, raw = (atrac[kind].read_bytes() for kind in ("oma", "raw"))
    assert raw == pinned and oma.endswith(raw)
    block = 384 if kbps == 132 else 192
    assert len(kai) % block == len(pinned) % block == 0
    assert kai_header["block_bytes"] == pinned_header["block_bytes"] == block
    streamed = run(stream, str(kbps), input=pcm.tobytes(), capture_output=True).stdout
    assert streamed == kai
    result = {"fixture": name, "kbps": kbps, "source_samples": len(pcm),
              "source_pcm_sha256": sha(pcm.tobytes()),
              "source_peak": float(np.max(np.abs(pcm.astype(np.float64))) / 32768),
              "source_at_pcm_rails": int(np.count_nonzero((pcm == -32768) | (pcm == 32767))),
              "native_stream_equals_riff_payload": True,
              "pinned_payloads_match": True, "oma_header_bytes": len(oma) - len(raw),
              "frame_bytes": block, "kai_frames": len(kai)//block, "pinned_frames": len(raw)//block,
              "kai_riff_header": kai_header, "pinned_riff_header": pinned_header}
    decoded = {}
    for kind in ("kai", "riff", "oma"):
        decoded[kind], error = try_decode(atrac[kind])
        if error:
            result[kind + "_ffmpeg_error"] = error
        if (kai if kind == "kai" else pinned):
            result[kind + "_probe"] = probe(atrac[kind], block)
    if decoded["riff"] is not None and decoded["oma"] is not None:
        result["pinned_riff_oma_decoded_equal"] = bool(np.array_equal(decoded["riff"], decoded["oma"]))
    check_lag = name in {"sweep", "dense_mix", "edge_16999", "impulses"} or name.startswith("markers")
    # This FFmpeg decoder returns opposite polarity to the source and the
    # candidate C decoder for both payloads. Correct that common sign before
    # correlation and scoring, and retain the full frame decode for coverage.
    lags = {"kai": 1093, "riff": 1162, "oma": 1162}
    common = max(0, min([len(pcm)] + [len(y)-lags[k] for k, y in decoded.items() if y is not None]))
    for kind, samples in decoded.items():
        if samples is None:
            continue
        result[kind + "_ffmpeg"] = measure_pcm(pcm, -samples, lags[kind], common)
        if check_lag:
            result[kind + "_ffmpeg_measured_lag"] = measure_pcm(pcm, -samples).get("lag")
            uncorrected = measure_pcm(pcm, samples, lags[kind]).get("overlap", {})
            result[kind + "_ffmpeg_uncorrected_correlation"] = uncorrected.get("correlation")
    sony = {kind: sony_style_decode(atrac[kind], candidate, work) for kind in ("kai", "riff")}
    common = max(0, min(len(pcm), len(sony["kai"]), len(sony["riff"]) - 69))
    for kind, samples in sony.items():
        lag = 0 if kind == "kai" else 69
        result[kind + "_sony_style"] = measure_pcm(pcm, samples, lag, common)
        if check_lag:
            result[kind + "_sony_style_measured_lag"] = measure_pcm(pcm, samples).get("lag")
        if name == "impulses":
            for label, index in (("head", 0), ("interior", 20000), ("tail", len(pcm)-1)):
                index += lag
                if index < len(samples):
                    result[kind + "_impulse_" + label] = {
                        "left_sample": float(samples[index, 0]),
                        "pre_rms_64": rms(samples[max(0, index-64):index]),
                        "post_rms_64": rms(samples[index+1:index+65]),
                    }
    if name == "edge_16999":
        result["raw_ffmpeg_error"] = try_decode(atrac["raw"])[1]
        wrapped = base.with_suffix(".remux.oma")
        try:
            run(TOOLS["ffmpeg"], "-v", "error", "-xerror", "-i", atrac["kai"], "-c:a", "copy",
                "-f", "oma", wrapped, capture_output=True)
            result["kai_oma_payload_identical"] = wrapped.read_bytes().endswith(kai)
            result["kai_oma_probe"] = probe(wrapped, block)
            result["kai_oma_decoded_equal"] = bool(np.array_equal(decode(wrapped), decoded["kai"]))
        except subprocess.CalledProcessError as error:
            result["kai_oma_error"] = error.stderr.decode().strip()
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--stream", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="new directory outside the repository")
    parser.add_argument("--fixture", action="append", help="optional generated fixture name filter")
    parser.add_argument("--no-bench", action="store_true")
    args = parser.parse_args()
    for name in ("ffmpeg", "ffprobe", "atracdenc", "atracdenc-aal"):
        env = "BBT_" + name.upper().replace("-", "_") + "_PATH"
        path = Path(os.environ[env])
        if not path.is_absolute() or not os.access(path, os.X_OK) or not path.is_file():
            parser.error(f"{env} must be an absolute executable path")
        TOOLS[name] = path
    args.out.mkdir()
    tools = {name: {"path": str(path), "sha256": sha(path.read_bytes())}
             for name, path in {**TOOLS, "candidate": args.candidate, "stream": args.stream}.items()}
    for name in ("ffmpeg", "ffprobe", "atracdenc-aal"):
        flag = "--version" if name == "atracdenc-aal" else "-version"
        tools[name]["version"] = run(TOOLS[name], flag, capture_output=True, text=True).stdout.splitlines()[0]
    cases, timings = [], []
    for name, pcm in fixtures():
        if args.fixture and name not in args.fixture:
            continue
        wav_write(args.out / f"{name}.wav", pcm)
        for kbps in (132, 66):
            row = compare(args.out, name, pcm, args.candidate, args.stream, kbps)
            cases.append(row)
            print(name, kbps, row["kai_frames"], row["pinned_frames"], flush=True)
        if name == "dense_mix" and not args.no_bench:
            for repeat in (15, 75):
                repeated = np.tile(pcm, (repeat, 1))
                wav = args.out / f"bench_{repeat}.wav"
                raw = args.out / f"bench_{repeat}.pcm"
                wav_write(wav, repeated)
                raw.write_bytes(repeated.tobytes())
                duration = len(repeated) / RATE
                for kbps in (132, 66):
                    jobs = {
                        "candidate": (commands(args.candidate, kbps, wav, args.out / "bench.at3", "kai"), None),
                        "pinned": (commands(args.candidate, kbps, wav, args.out / "bench-pinned.at3", "riff"), None),
                        "stream": ([args.stream, str(kbps)], raw),
                    }
                    trials = {name: [] for name in jobs}
                    for _ in range(5):
                        for key, (command, stdin) in jobs.items():
                            trials[key].append(bench(command, stdin))
                    for key, samples in trials.items():
                        seconds = statistics.median(x["seconds"] for x in samples)
                        timings.append(dict(encoder=key, kbps=kbps, audio_seconds=duration,
                                            median_seconds=seconds, realtime_factor=duration/seconds,
                                            max_rss_bytes=max(x["rss_bytes"] for x in samples), trials=samples))
    report = {"tools": tools, "numpy": np.__version__, "cases": cases, "benchmarks": timings}
    (args.out / "results.json").write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")


if __name__ == "__main__":
    main()
