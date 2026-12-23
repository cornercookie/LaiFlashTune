"""產生 rgcalc 測試用的樣本（跟 src/rgcalc.rs 的 gen_i16 一模一樣），存成 WAV 給 ffmpeg 的 ebur128 量。
用法：python3 gen.py 輸出資料夾"""
import struct, sys, wave, os

M = (1 << 64) - 1

def gen_i16(n_frames, channels, seed, noise_shift, tri_amp):
    x = seed
    out = []
    for i in range(n_frames):
        phase = i % 48
        if phase < 24:
            tri = -tri_amp + phase * tri_amp // 12
        else:
            tri = tri_amp - (phase - 24) * tri_amp // 12
        for _ in range(channels):
            x ^= (x << 13) & M
            x ^= x >> 7
            x ^= (x << 17) & M
            noise = ((x >> 48) - 32768) >> noise_shift
            out.append(max(-32768, min(32767, noise + tri)))
    return out

def save(path, samples, rate, ch):
    with wave.open(path, 'wb') as w:
        w.setnchannels(ch); w.setsampwidth(2); w.setframerate(rate)
        w.writeframes(struct.pack('<%dh' % len(samples), *samples))

out = sys.argv[1]
a = gen_i16(48000 * 8, 2, 0x9E3779B97F4A7C15, 3, 4000)
b = gen_i16(44100 * 8, 2, 12345, 5, 9000)
m = gen_i16(48000 * 6, 1, 777, 4, 0)
q = gen_i16(48000 * 5, 2, 4242, 4, 2000)
save(os.path.join(out, 'a.wav'), a, 48000, 2)
save(os.path.join(out, 'b.wav'), b, 44100, 2)
save(os.path.join(out, 'mono.wav'), m, 48000, 1)
save(os.path.join(out, 'album.wav'), a + q, 48000, 2)
