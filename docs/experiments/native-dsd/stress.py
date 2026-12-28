from pathlib import Path
import struct
import sys

import numpy as np
from scipy.io.wavfile import read, write

from measure import LOWPASS, analyze, db, emit, inspect, run


def main():
    cli, fixtures, out = map(Path, sys.argv[1:4])
    out.mkdir()
    src = fixtures / "src512.dsf"
    rate, pcm = read(fixtures / "decoded512-dsf.wav")
    section = pcm[rate//8:rate//8+rate//2, 0]
    power = 2 * (abs(np.fft.rfft(section)) / len(section))**2
    emit(mode="filtered_pcm", tone_1k=db(2 * power[500]), tone_60k=db(2 * power[30000]))
    for source in (128, 256, 512):
        pcm_path = fixtures / f"decoded{source}-dsf.wav"
        for gain, dithering in ((0, False), (0, True), (6.0205999, False), (6.0205999, True)):
            dst = out / f"dsd64-{source}-{gain}-{dithering}.dsf"
            options = ["--dither"] if dithering else []
            result = run([cli, pcm_path, dst, "--rate", 64, "--gain", gain, *options])
            emit(mode="dither_gain", source=source, gain=gain, dither=dithering,
                 **result, **analyze(inspect(dst)))

    for order, modulator in ((5, "crfb"), (6, "crfb"), (7, "crfb"), (8, "crfb"),
                              (7, "crfb-dsd64-h144")):
        dst = out / f"dsd64-{modulator}-{order}.dsf"
        result = run([cli, fixtures / "decoded512-dsf.wav", dst, "--rate", 64,
                      "--gain", 6.0205999, "--order", order, "--modulator", modulator])
        emit(mode="modulator", source=512, order=order, modulator=modulator,
             **result, **analyze(inspect(dst)))

    fs = 352800
    t = np.arange(fs * 4) / fs
    # Above the PCM ±1 nominal full scale, before the candidate's 0.5 gain
    # convention, followed by silence and then a quiet tone.
    x = np.where(t < 1, 2.4*np.sin(2*np.pi*1000*t), 0.02*np.sin(2*np.pi*1000*t))
    x[(t >= 1) & (t < 2)] = 0
    wav = out / "overload.wav"
    write(wav, fs, np.column_stack([x, -x]))
    for gain, bound in ((-8, "clip"), (0, "clip"), (0, "hard"), (0, "soft")):
        dst = out / f"overload-{gain}-{bound}.dsf"
        result = run([cli, wav, dst, "--rate", 64, "--gain", gain, "--bound", bound])
        rate, _, packed, order, _, _ = inspect(dst)
        bits = np.unpackbits(packed[0], bitorder=order).astype(np.float64) * 2 - 1
        powers = []
        for at in (0.25, 1.25, 2.25):
            cut = bits[int(at*rate):int((at+0.5)*rate)]
            spec = 2 * (abs(np.fft.rfft(cut)) / len(cut))**2
            powers.append((db(2 * spec[500]), db(spec[10:10001].sum() - spec[500])))
        emit(mode="stress", bound=bound, gain=gain, sections=powers, **result)

    if len(sys.argv) > 4:
        alias_test(Path(sys.argv[4]), out)


def alias_test(ffmpeg, out):
    # First-order pulse-density test fixture with only an ultrasonic input tone.
    # 351.8 kHz folds to 1 kHz at the 352.8 kHz intermediate clock.
    rate = 22579200
    t = np.arange(rate // 2) / rate
    integral = np.floor(np.cumsum(0.5 + 0.15 * np.sin(2 * np.pi * 351800 * t)))
    bits = np.diff(integral, prepend=0).astype(np.uint8)
    packed = np.packbits(bits, bitorder="little").tobytes()
    payload = packed.ljust((len(packed) + 4095) // 4096 * 4096, b"\0")
    source = out / "ultrasonic-alias-probe.dsf"
    head = struct.pack("<4sQQQ4sQIIIIIIQII4sQ", b"DSD ", 28, 92 + len(payload), 0,
                       b"fmt ", 52, 1, 0, 1, 1, rate, 1, len(bits), 4096, 0,
                       b"data", 12 + len(payload))
    source.write_bytes(head + payload)
    for label, filt in (("minimal", "aresample=352800:osf=dbl:filter_size=1:cutoff=1"),
                        ("experiment", LOWPASS)):
        dst = out / f"alias-{label}.wav"
        run([ffmpeg, "-v", "error", "-xerror", "-i", source, "-af", filt, "-c:a", "pcm_f64le", dst])
        fs, pcm = read(dst)
        x = pcm[fs//8:3*fs//8]
        fft = np.fft.rfft(x)
        emit(mode="alias", filter=label, tone_1k=db((2 * abs(fft[250]) / len(x)) ** 2))


if __name__ == "__main__":
    main()
