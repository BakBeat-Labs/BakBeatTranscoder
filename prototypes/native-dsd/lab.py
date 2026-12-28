# SPDX-License-Identifier: MPL-2.0
"""Development measurements for the isolated native DSD executable."""

import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import time

import numpy as np
from scipy.io.wavfile import read, write

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "docs/experiments/native-dsd"))
from measure import FORMATS, db, emit, iff_chunk, inspect, run, spectrum, tag
from real import compare_window, header, sha

RATES = (64, 128, 256)
PCM_RATE = 352800
UNITY_DB = 20 * np.log10(2.0)
MARKERS = (602, 810, 1010, 60, 1302, 1602)
RESPONSE = (32, 1000, 10000, 18000, 20000, 25000, 30000, 40000)


def decode_command(args, source, dest, rate, *extra):
    return [str(value) for value in (args.encoder, source, dest, "--max-rate", rate,
                                      "--ffmpeg", args.ffmpeg, *extra)]


def convert(args, source, dest, rate, *extra, required=True):
    result = run(decode_command(args, source, dest, rate, *extra), required)
    return dict(result["event"], wall=result["seconds"], exit=result["code"], stderr=result["stderr"])


def probe(args, dest, rate, channels):
    stream = json.loads(subprocess.check_output(
        [args.ffprobe, "-v", "error", "-select_streams", "a:0", "-show_entries",
         "stream=codec_name,sample_rate,channels", "-of", "json", dest]
    ))["streams"][0]
    expected = "dsd_lsbf_planar" if dest.suffix == ".dsf" else "dsd_msbf"
    assert (stream["codec_name"], int(stream["sample_rate"]), stream["channels"]) == (
        expected, rate * 44100 // 8, channels)


def pack_as_bits(info):
    return np.unpackbits(info[2], axis=1, bitorder=info[3])[:, :info[1]]


def matrix(args):
    for source in (128, 256, 512):
        originals = {ext: args.fixtures / f"src{source}.{ext}" for ext in FORMATS}
        hashes = {ext: sha(path) for ext, path in originals.items()}
        for target in (rate for rate in RATES if rate < source):
            first = None
            for ext_in, ext_out in itertools.product(FORMATS, repeat=2):
                src = originals[ext_in]
                dst = args.out / f"{source}-{ext_in}-{target}.{ext_out}"
                stats = convert(args, src, dst, target)
                info = inspect(dst)
                probe(args, dst, target, 2)
                expected_count = inspect(src)[1] * target // source
                assert info[1] == expected_count == stats["stored_samples"]
                assert b"Native DSD fixture" in info[4] and tag()[-68:] in info[4]
                bits = pack_as_bits(info)
                digest = hashlib.sha256(bits.tobytes()).hexdigest()
                if first is None:
                    first = digest
                    # A container can have perfect headers and still repeat
                    # an earlier block. Check both signal levels and placement.
                    left, right = (spectrum(channel, info[0], 0.125, 0.5) for channel in bits)
                    assert abs(db(2 * left[500]) - (-32.94 + stats["gain_db"])) < 0.2
                    assert abs(db(2 * right[8500]) - (-31.19 + stats["gain_db"])) < 0.2
                    assert db(left[500] / max(1e-30, right[500])) > 60
                    assert db(right[8500] / max(1e-30, left[8500])) > 60
                assert digest == first, (source, target, ext_in, ext_out)
                emit(mode="matrix", pair=f"{ext_in}/{ext_out}", bit_hash=digest, **stats)
        assert hashes == {ext: sha(path) for ext, path in originals.items()}

    src = args.fixtures / "src512.dsf"
    odd = args.out / "partial-source.dsf"
    shutil.copyfile(src, odd)
    with odd.open("r+b") as f:
        f.seek(64)
        count = struct.unpack("<Q", f.read(8))[0] - 5
        f.seek(64)
        f.write(struct.pack("<Q", count))
    partial = {}
    for ext in FORMATS:
        dst = args.out / f"partial-64.{ext}"
        stats = convert(args, odd, dst, 64)
        assert stats["logical_samples"] == count // 8
        expected = stats["logical_samples"]
        if ext == "dff":
            expected = (expected + 7) // 8 * 8
        assert inspect(dst)[1] == stats["stored_samples"] == expected
        partial[ext] = stats
    emit(mode="partial_byte", **partial)

    dst = args.out / "pass-through.dsf"
    for ceiling in (128, 512):
        result = convert(args, args.fixtures / "src128.dsf", dst, ceiling)
        assert result["status"] == "passthrough" and not dst.exists()
    assert convert(args, src, dst, 64, "--gain-db", 6.1, required=False)["exit"]
    assert not dst.exists()
    before = sha(src)
    alias = args.out / "existing-hardlink.dsf"
    os.link(src, alias)
    result = convert(args, src, alias, 64, required=False)
    assert result["exit"] and sha(src) == sha(alias) == before
    alias.unlink()
    truncated = args.out / "truncated-source.dsf"
    truncated.write_bytes(src.read_bytes()[:8192])
    result = convert(args, truncated, dst, 64, required=False)
    assert result["exit"] and not dst.exists()
    emit(mode="guards", passthrough=True, overwrite_rejected=True, truncation_rejected=True)

    native_dff = args.out / "native-metadata.dff"
    data = bytearray((args.fixtures / "src128.dff").read_bytes())
    artist = b"Fixture native artist"
    data += iff_chunk(b"DIIN", iff_chunk(b"DIAR", struct.pack(">I", len(artist)) + artist))
    struct.pack_into(">Q", data, 4, len(data) - 12)
    native_dff.write_bytes(data)
    converted_dsf = args.out / "native-metadata-64.dsf"
    convert(args, native_dff, converted_dsf, 64)
    metadata = inspect(converted_dsf)[4]
    assert artist in metadata and b"Native DSD fixture" in metadata and tag()[-68:] in metadata
    emit(mode="dff_metadata", native_artist=True, id3_title=True, artwork_exact=True)

    t = np.arange(PCM_RATE) / PCM_RATE
    layouts = ((1, (602,), 1, "C   "), (5, (602, 810, 1010, 1302, 1602), 6, "MLFTMRGTC   LS  RS  "),
               (6, MARKERS, 7, "MLFTMRGTC   LFE LS  RS  "))
    for channels, markers, dsf_type, dff_ids in layouts:
        wav = args.out / f"markers-{channels}.wav"
        write(wav, PCM_RATE, np.column_stack([0.1 * np.sin(2*np.pi*f*t) for f in markers]))
        for ext_in in FORMATS:
            source = args.out / f"markers-{channels}-source.{ext_in}"
            run([args.fixture_encoder, wav, source, "--rate", 256, "--gain", 0])
            for ext in FORMATS:
                target = args.out / f"markers-{channels}-{ext_in}-128.{ext}"
                convert(args, source, target, 128)
                probe(args, target, 128, channels)
                info = inspect(target)
                assert info[5] == (dsf_type if ext == "dsf" else dff_ids)
                powers = [spectrum(x, info[0], 0.25, 0.5) for x in pack_as_bits(info)]
                levels = [[db(p[f//2]) for f in markers] for p in powers]
                if channels > 1:
                    margin = min(row[i] - max(value for j, value in enumerate(row) if j != i)
                                 for i, row in enumerate(levels))
                    assert margin > 30
                else:
                    assert levels[0][0] > -35
                    margin = None
                emit(mode="layout", channels=channels, pair=f"{ext_in}/{ext}",
                     minimum_marker_margin_db=margin)


def quality_wav(path):
    t = np.arange(PCM_RATE) / PCM_RATE
    tone = np.sin(2 * np.pi * 1000 * t)
    transient = np.zeros_like(t)
    transient[PCM_RATE//2] = 0.96
    # Two independently marked channels in the multitone window.
    phase = [np.sin(2*np.pi*f*t) for f in RESPONSE]
    multitone = 0.06 * sum(phase)
    transient_stress = 0.72 * tone + 0.25 * np.sin(2*np.pi*19000*t)
    segments = (0*t, 1e-4*tone, 0.4*tone, 0.99*tone, transient, multitone, transient_stress)
    left = np.concatenate(segments)
    right = np.concatenate((*segments[:4], np.roll(transient, PCM_RATE//8),
                            0.06 * sum(phase[::2]), -transient_stress))
    write(path, PCM_RATE, np.column_stack((left, right)))


def spectral_metrics(info):
    rate = info[0]
    channel = pack_as_bits(info)[0]
    spectra = [spectrum(channel, rate, sec + 0.25, 0.5) for sec in (0, 1, 2, 3, 5, 6)]
    out = {}
    for power, label in zip(spectra[:4], ("silence", "quiet", "mid", "hot")):
        signal = power[500] if label != "silence" else 0
        harmonic = sum(power[500 * order] for order in range(2, 21))
        band = power[10:10001].sum()
        noise = band - signal - (harmonic if label != "silence" else 0)
        out[label] = dict(
            fundamental_dbfs=db(2 * signal), noise_dbfs=db(noise),
            thd_db=db(harmonic / signal) if signal else None,
            sinad_db=db(signal / max(1e-30, band - signal)) if signal else None,
            band_20_50_dbfs=db(power[10001:25001].sum()),
            band_50_100_dbfs=db(power[25001:50001].sum()),
            band_100_200_dbfs=db(power[50001:100001].sum()),
        )
    out["response_dbfs"] = {str(f): db(2 * spectra[4][f//2]) for f in RESPONSE}
    out["multitone_residual_dbfs"] = db(spectra[5][10:10001].sum() - spectra[5][500] - spectra[5][9500])
    return out


def transient_metrics(info):
    rate = info[0]
    channel = pack_as_bits(info)[0]
    left, right = round(4.48 * rate), round(4.52 * rate)
    signal = channel[left:right].astype(np.float64) * 2 - 1
    spectrum = np.fft.rfft(signal)
    spectrum[np.fft.rfftfreq(len(signal), 1 / rate) > 20000] = 0
    filtered = np.fft.irfft(spectrum, len(signal))
    offset = np.argmax(np.abs(filtered))
    peak = abs(filtered[offset])
    guard = round(0.002 * rate)
    return dict(offset_us=round((offset + left - 4.5 * rate) * 1e6 / rate, 3),
                peak_dbfs=db(peak**2),
                pre_rms_dbfs=db(np.mean(filtered[:len(filtered)//2-guard]**2)),
                post_rms_dbfs=db(np.mean(filtered[len(filtered)//2+guard:]**2)))


def filter_response(args, source, pcm, cutoff, taps):
    factor = 2 * cutoff / pcm
    data = subprocess.check_output(
        [args.ffmpeg, "-nostdin", "-v", "error", "-xerror", "-i", source, "-map", "0:a:0",
         "-af", f"aresample={pcm}:osf=dbl:tsf=dblp:filter_size={taps}:cutoff={factor:.10f}",
         "-c:a", "pcm_f64le", "-f", "f64le", "pipe:1"]
    )
    frames = np.frombuffer(data, dtype="<f8").reshape(-1, 2)
    wave = frames[5*pcm + pcm//4:5*pcm + 3*pcm//4, 0]
    levels = np.abs(np.fft.rfft(wave)) / (len(wave)/2)
    return {str(f): db((levels[f//2]/levels[500])**2) for f in RESPONSE}


def tune(args):
    wav = args.out / "signals.wav"
    quality_wav(wav)
    source = args.out / "signals-512.dsf"
    run([args.fixture_encoder, wav, source, "--rate", 512, "--gain", 0])
    source_metrics = spectral_metrics(inspect(source))
    emit(mode="tune_source", **source_metrics)

    cases = []
    for pcm_rate, cutoff, taps in ((88200, 28000, 128), (176400, 28000, 128),
                                   (352800, 30000, 192), (176400, 24500, 192),
                                   (176400, 32000, 192), (176400, 28000, 192)):
        cases.append((pcm_rate, cutoff, taps, 5, 0, False, "crfb", "linear"))
        emit(mode="filter", pcm_rate=pcm_rate, cutoff_hz=cutoff, taps=taps,
             response_db=filter_response(args, source, pcm_rate, cutoff, taps))
    for order, gain, dither in itertools.product((5, 6, 7, 8), (0, 3, UNITY_DB), (False, True)):
        cases.append((176400, 28000, 192, order, gain, dither, "crfb", "linear"))
    for interp in ("minimum", "apodizing", "long"):
        cases.append((88200, 28000, 128, 5, 0, False, "crfb", interp))
    cases.extend((pcm, 28000, taps, order, gain, dither, "crfb", "linear")
                 for (pcm, taps), (order, gain, dither) in itertools.product(
                     ((88200, 128), (88200, 192), (176400, 128)),
                     ((6, UNITY_DB, True), (7, 3, False))))
    cases.extend((176400, 28000, 192, 7, gain, dither, "crfb-dsd64-h144", "linear")
                 for gain, dither in itertools.product((0, 3, UNITY_DB), (False, True)))
    for index, (pcm, cutoff, taps, order, gain, dither, mod, interp) in enumerate(dict.fromkeys(cases)):
        dst = args.out / f"sweep-{index:02d}.dsf"
        options = ["--pcm-rate", pcm, "--cutoff-hz", cutoff, "--filter-size", taps, "--order", order,
                   "--gain-db", gain, "--modulator", mod, "--interpolator", interp]
        if dither:
            options.append("--dither")
        result = convert(args, source, dst, 64, *options, required=False)
        if result["exit"]:
            emit(mode="sweep_failed", index=index, options=options, **result)
            continue
        measurements = spectral_metrics(inspect(dst))
        reference = source_metrics["response_dbfs"]
        relative = {f: level - reference[f] for f, level in measurements["response_dbfs"].items()}
        response = {f: round(level - relative["1000"], 3) for f, level in relative.items()}
        emit(mode="sweep", index=index, response_relative_to_1k_db=response,
             **result, **measurements)

def timed_tree(command):
    """Sample the process and decoder RSS; stdout and stderr are seekable logs."""
    import psutil

    start = time.perf_counter()
    with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as errors:
        with subprocess.Popen(command, stdout=output, stderr=errors) as child:
            parent = psutil.Process(child.pid)
            peak = decoder_peak = tree_peak = 0
            while child.poll() is None:
                try:
                    own = parent.memory_info().rss
                    descendants = 0
                    for process in parent.children(recursive=True):
                        try:
                            descendants += process.memory_info().rss
                        except psutil.NoSuchProcess:
                            pass
                    peak, decoder_peak = max(peak, own), max(decoder_peak, descendants)
                    tree_peak = max(tree_peak, own + descendants)
                except psutil.NoSuchProcess:
                    break
                time.sleep(0.02)
            errors.seek(0)
            assert child.wait() == 0, errors.read().decode(errors="replace")
        output.seek(0)
        report = json.load(output)
    return dict(report, wall=round(time.perf_counter() - start, 3),
                encoder_rss_mib=round(peak/2**20, 2), decoder_rss_mib=round(decoder_peak/2**20, 2),
                simultaneous_rss_mib=round(tree_peak/2**20, 2))


def music(args):
    for number, sources, outputs in ((2, (128, 256, 512), FORMATS), (3, (512,), ("dsf",)),
                                      (4, (512,), ("dsf",))):
        for source in sources:
            path, = (args.pack / f"DSD {source} - 2ch").glob(f"{number:02}*.dsf")
            targets = tuple(rate for rate in args.music_targets if rate < source
                            and (number == 2 or rate == 64))
            if not targets:
                continue
            before = sha(path)
            for target in targets:
                for ext in outputs:
                    dest = args.out / f"track-{number:02}-DSD{source}-to-DSD{target}.{ext}"
                    stats = timed_tree(decode_command(args, path, dest, target))
                    probe(args, dest, target, 2)
                    assert stats["stored_samples"] == header(path)[1] * target // source
                    with path.open("rb") as original:
                        original.seek(20)
                        original.seek(struct.unpack("<Q", original.read(8))[0])
                        original_tag = original.read()
                    if ext == "dsf":
                        assert header(dest)[2:] == header(path)[2:]
                        with dest.open("rb") as copy:
                            copy.seek(20)
                            copy.seek(struct.unpack("<Q", copy.read(8))[0])
                            assert original_tag == copy.read()
                    elif stats["id3_bytes"]:
                        with dest.open("rb") as stream:
                            stream.seek(-(stats["id3_bytes"] + stats["id3_bytes"] % 2 + 12), 2)
                            assert stream.read(4) == b"ID3 "
                            assert struct.unpack(">Q", stream.read(8))[0] == len(original_tag)
                            assert stream.read(len(original_tag)) == original_tag
                    emit(mode="music", track=number, format=ext, **stats)
                    if (number, source, target, ext) == (2, 512, 64, "dsf"):
                        compare_window(args.ffmpeg, path, dest)
            assert sha(path) == before


def selected(args):
    emit(mode="selected_source", transient=transient_metrics(inspect(args.signal_source)))
    for target in RATES:
        dest = args.out / f"signals-DSD512-to-DSD{target}.dsf"
        result = convert(args, args.signal_source, dest, target)
        assert result["recording_gain_db"] <= 0
        assert all(not any(c.values()) for c in result["counters"])
        info = inspect(dest)
        emit(mode="selected", **result, **spectral_metrics(info),
             transient=transient_metrics(info),
             filter_response_db=filter_response(args, args.signal_source, result["pcm_rate"],
                                                result["cutoff_hz"], result["filter_size"]))


def higher(args):
    for target in (128, 256):
        orders = (5, 6, 7) if target == 128 else (5, 6, 7, 8)
        for order, dither in itertools.product(orders, (False, True)):
            dest = args.out / f"signals-DSD{target}-order{order}-dither{dither}.dsf"
            extra = ("--dither",) if dither else ("--no-dither",)
            result = convert(args, args.signal_source, dest, target, "--order", order, *extra,
                             required=False)
            if result["exit"]:
                emit(mode="higher_failed", target=target, order=order, dither=dither, **result)
            else:
                emit(mode="higher", **result, **spectral_metrics(inspect(dest)))


def unity_probe(args):
    """Screen raised bounds using the upstream research CLI, never the prototype."""
    fixture = args.out / "signals.wav"
    quality_wav(fixture)
    fs, wave = read(fixture)
    hot = args.out / "signals-peak061.wav"
    write(hot, fs // 2, wave[::2] * (0.61 / 0.99))
    sources = [hot]
    if args.signal_source:
        music = args.out / "music-intermediate.wav"
        run([args.ffmpeg, "-v", "error", "-xerror", "-i", args.signal_source, "-map", "0:a:0",
             "-af", "aresample=176400:osf=dbl:tsf=dblp:filter_size=192:cutoff=0.3174603175",
             "-c:a", "pcm_f64le", music])
        sources.append(music)
    for source in sources:
        for target in RATES:
            configs = [("crfb", order) for order in (5, 6, 7)] + [("second-order", 7)]
            if target == 64:
                configs.append(("crfb-dsd64-h144", 7))
            cases = [(kind, order, UNITY_DB, 0.62) for kind, order in configs]
            cases.append(("crfb", 7, 4.35, 0.51))
            for modulator, order, gain, bound in cases:
                suffix = f"-{target}-{modulator}-{order}-{bound}"
                options = ["--dither"] if target == 128 else []
                result = run([args.fixture_encoder, source, "--out-dir", args.out, "--suffix", suffix,
                              "--format", "dsf", "--rate", target, "--gain", gain, "--limit", bound,
                              "--modulator", modulator, "--order", order, "--json", *options])
                event = result["event"]
                path = Path(event["output"])
                assert path.resolve().parent == args.out.resolve()
                clean = not any(event[field] for field in ("limited", "clipped", "resets"))
                metrics = spectral_metrics(inspect(path)) if clean and source == hot else {}
                emit(mode="unity_probe", source=source.name, target=target, modulator=modulator,
                     order=order, bound=bound, gain_db=gain, **event, **metrics)
                path.unlink()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=("matrix", "tune", "music", "selected", "higher", "unity-probe"))
    parser.add_argument("out", type=Path)
    for tool in ("encoder", "ffmpeg", "ffprobe", "fixture-encoder"):
        parser.add_argument("--" + tool, type=Path, required=True)
    parser.add_argument("--fixtures", type=Path)
    parser.add_argument("--pack", type=Path)
    parser.add_argument("--music-targets", type=int, nargs="+", choices=RATES, default=RATES)
    parser.add_argument("--signal-source", type=Path)
    args = parser.parse_args()
    args.out.mkdir()
    {"matrix": matrix, "tune": tune, "music": music, "selected": selected,
     "higher": higher, "unity-probe": unity_probe}[args.suite](args)
