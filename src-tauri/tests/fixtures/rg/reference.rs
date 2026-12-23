// ffmpeg 6.1.1 的 ebur128 濾波器量 gen.py 產生的 a.wav、b.wav、album.wav、mono.wav 的 integrated loudness（LUFS）。
// 產生方式見同資料夾的 README.md。
const REF_VALUES: [f64; 4] = [-15.0, -12.9, -16.5, -25.7];
