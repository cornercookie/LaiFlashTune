# ReplayGain 計算的參考值

`src/rgcalc.rs` 的測試用整數產生器（xorshift64 白噪音加三角波）產生樣本，跟 `gen.py` 產生的完全一樣，所以不用把音檔放進 repo。

參考值來自 ffmpeg 6.1.1（Ubuntu 24.04 套件）的 `ebur128` 濾波器：

```
python3 gen.py /tmp
for f in a b album mono; do ffmpeg -nostats -hide_banner -i /tmp/$f.wav -af ebur128 -f null - 2>&1 | grep -E '^ +I:' | tail -1; done
```

| 檔案 | 內容 | ffmpeg ebur128 I |
| --- | --- | --- |
| a.wav | 48 kHz 立體聲 8 秒 | −15.0 LUFS |
| b.wav | 44.1 kHz 立體聲 8 秒 | −12.9 LUFS |
| album.wav | a.wav 接一段 48 kHz 立體聲 5 秒較小聲的 | −16.5 LUFS |
| mono.wav | 48 kHz 單聲道 6 秒 | −25.7 LUFS |

ffmpeg 只印到小數點後一位，所以「相差 0.1 dB 以內」實際上含有最多 0.05 的四捨五入誤差。
同一批檔案用 ffmpeg 的 `loudnorm`（先升頻到 192 kHz）量，數值會差到 0.7 LU，不拿來當參考。
