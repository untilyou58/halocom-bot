"""Built-in royalty-free music beds, synthesized with numpy at image build time.

python -m vw.music /app/music   ->  calm.wav (~85 BPM pad + soft keys), upbeat.wav (~118 BPM with drums)
Both are exact multiples of a bar so `-stream_loop -1` loops them without a seam.
"""
import os
import sys
import wave

import numpy as np

SR = 48000


def _note(n):
    return 440.0 * 2 ** ((n - 69) / 12)


def _adsr(n, a, d, s, r, sr=SR):
    t = np.arange(n) / sr
    env = np.ones(n) * s
    na, nd, nr = int(a * sr), int(d * sr), int(r * sr)
    env[:na] = np.linspace(0, 1, na, endpoint=False) if na else env[:na]
    if nd:
        env[na:na + nd] = np.linspace(1, s, len(env[na:na + nd]), endpoint=False)
    if nr and n > nr:
        env[-nr:] *= np.linspace(1, 0, nr)
    return env[:len(t)]


def _lowpass(x, cutoff, sr=SR):
    # one-pole low-pass applied twice (12 dB/oct), vectorised via lfilter-like recursion in chunks
    a = np.exp(-2 * np.pi * cutoff / sr)
    y = np.empty_like(x)
    for _ in range(2):
        acc = 0.0
        out = np.empty_like(x)
        # python loop over blocks of the recursion is slow; use cumulative trick per block
        b = 32  # keep a**b far from underflow
        for i in range(0, len(x), b):
            blk = x[i:i + b]
            k = np.arange(len(blk))
            pw = a ** k
            # y[n] = a*y[n-1] + (1-a)*x[n]  ->  y[n] = a^(n+1) acc + (1-a) sum a^(n-m) x[m]
            c = np.cumsum(blk / pw) * (1 - a)
            out[i:i + b] = pw * c + acc * pw * a
            acc = out[i + len(blk) - 1]
        x = out
    y[:] = x
    return y


def _saw(f, t, detune=0.0):
    ph = (f * (1 + detune)) * t
    return 2 * (ph - np.floor(ph + 0.5))


def _reverb(x, sr=SR):
    out = x.copy()
    for d, g in ((0.031, 0.35), (0.047, 0.3), (0.071, 0.25), (0.113, 0.2), (0.173, 0.14), (0.251, 0.1)):
        n = int(d * sr)
        out[n:] += g * x[:-n]
    return out


def _place(buf, start, sig):
    a = int(start)
    if a >= len(buf):
        return
    m = min(len(sig), len(buf) - a)
    buf[a:a + m] += sig[:m]
    # wrap the tail to the start so the loop is seamless
    if m < len(sig):
        rest = sig[m:]
        buf[:len(rest)] += rest[:len(buf)]


def _chord_pad(buf, bars, beat, prog, gain, cutoff):
    bar = 4 * beat
    for i in range(bars):
        notes = prog[i % len(prog)]
        n = int(bar * SR * 1.15)
        t = np.arange(n) / SR
        sig = sum(_saw(_note(m), t, d) for m in notes for d in (-0.004, 0.004)) / (2 * len(notes))
        sig = _lowpass(sig, cutoff) * _adsr(n, 0.5, 0.5, 0.8, 0.9)
        _place(buf, i * bar * SR, gain * sig)


def _bass(buf, bars, beat, prog, gain, pattern):
    bar = 4 * beat
    for i in range(bars):
        root = prog[i % len(prog)][0] - 12
        for pos, length in pattern:
            n = int(length * beat * SR)
            t = np.arange(n) / SR
            f = _note(root)
            sig = (np.sin(2 * np.pi * f * t) + 0.3 * np.sin(4 * np.pi * f * t)) * _adsr(n, 0.005, 0.1, 0.7, 0.05)
            _place(buf, (i * bar + pos * beat) * SR, gain * sig)


def _keys(buf, bars, beat, prog, gain, step):
    """Soft plucked arpeggio (electric-piano like)."""
    bar = 4 * beat
    for i in range(bars):
        notes = prog[i % len(prog)]
        arp = [notes[0] + 12, notes[1] + 12, notes[2] + 12, notes[1] + 12]
        k = 0
        pos = 0.0
        while pos < 4 - 1e-9:
            n = int(beat * 1.5 * SR)
            t = np.arange(n) / SR
            f = _note(arp[k % len(arp)])
            sig = (np.sin(2 * np.pi * f * t) + 0.25 * np.sin(2 * np.pi * 2 * f * t) * np.exp(-t * 6)) * np.exp(-t * 3.2)
            _place(buf, (i * bar + pos * beat) * SR, gain * sig)
            pos += step
            k += 1


def _kick(n):
    t = np.arange(n) / SR
    f = 50 + 90 * np.exp(-t * 30)
    return np.sin(2 * np.pi * np.cumsum(f) / SR) * np.exp(-t * 7)


def _snare(n, rng):
    t = np.arange(n) / SR
    noise = _lowpass(rng.standard_normal(n), 6000) * np.exp(-t * 18)
    return 0.7 * noise + 0.35 * np.sin(2 * np.pi * 190 * t) * np.exp(-t * 25)


def _hat(n, rng):
    t = np.arange(n) / SR
    x = rng.standard_normal(n)
    x = x - _lowpass(x, 7000)
    return x * np.exp(-t * 55)


def _drums(buf, bars, beat, rng):
    bar = 4 * beat
    k, s, h = _kick(int(0.4 * SR)), _snare(int(0.3 * SR), rng), _hat(int(0.08 * SR), rng)
    for i in range(bars):
        b0 = i * bar
        for p in (0, 2, 2.5) if i % 2 else (0, 2):
            _place(buf, (b0 + p * beat) * SR, 0.9 * k)
        for p in (1, 3):
            _place(buf, (b0 + p * beat) * SR, 0.45 * s)
        for p in np.arange(0, 4, 0.5):
            _place(buf, (b0 + p * beat) * SR, (0.16 if p % 1 else 0.1) * h)


def _write(path, left, right):
    st = np.stack([left, right], axis=1)
    st /= np.max(np.abs(st)) / 0.7
    with wave.open(path, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(SR)
        w.writeframes((st * 32767).astype("<i2").tobytes())


def make_calm(path, bars=16):
    beat = 60 / 85
    prog = [(57, 60, 64, 67), (53, 57, 60, 64), (48, 52, 55, 59), (55, 59, 62, 65)]  # Am7 Fmaj7 Cmaj7 G7
    n = int(round(bars * 4 * beat * SR))
    pad, keys, bass = np.zeros(n), np.zeros(n), np.zeros(n)
    _chord_pad(pad, bars, beat, prog, 0.5, 1400)
    _keys(keys, bars, beat, prog, 0.22, 1.0)
    _bass(bass, bars, beat, prog, 0.35, [(0, 2.0), (2, 2.0)])
    mix = pad + _reverb(keys) + bass
    _write(path, mix + 0.15 * np.roll(_reverb(keys), 300), mix + 0.15 * np.roll(_reverb(keys), 700))


def make_upbeat(path, bars=16):
    beat = 60 / 118
    prog = [(60, 64, 67, 71), (57, 60, 64, 67), (53, 57, 60, 64), (55, 59, 62, 67)]  # Cmaj7 Am7 Fmaj7 G
    n = int(round(bars * 4 * beat * SR))
    rng = np.random.default_rng(7)
    pad, keys, bass, drums = np.zeros(n), np.zeros(n), np.zeros(n), np.zeros(n)
    _chord_pad(pad, bars, beat, prog, 0.28, 2200)
    _keys(keys, bars, beat, prog, 0.2, 0.5)
    _bass(bass, bars, beat, prog, 0.4, [(p, 0.45) for p in (0, 0.75, 1.5, 2, 2.75, 3.5)])
    _drums(drums, bars, beat, rng)
    mix = pad + _reverb(keys) * 0.8 + bass + drums
    _write(path, mix + 0.1 * np.roll(keys, 400), mix + 0.1 * np.roll(keys, 900))


if __name__ == "__main__":
    out = sys.argv[1] if len(sys.argv) > 1 else "/app/music"
    os.makedirs(out, exist_ok=True)
    make_calm(os.path.join(out, "calm.wav"))
    make_upbeat(os.path.join(out, "upbeat.wav"))
    print("music beds written to", out)
