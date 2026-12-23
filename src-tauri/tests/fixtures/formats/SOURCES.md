# 格式驗收樣本來源

以下樣本由 Hermes Agent 自動生成（1 kHz 正弦波，3 秒）：

- sample_44100_stereo.wav: 44100Hz, 2 聲道, 3秒, 440.0Hz 正弦波
- sample_44100_stereo.flac: 44100Hz, 2 聲道, 3秒, 440.0Hz 正弦波（WAV 無損轉 FLAC）
- sample_48000_stereo.wav: 48000Hz, 2 聲道, 3秒, 440.0Hz 正弦波
- sample_22050_mono.wav: 22050Hz, 1 聲道, 3秒, 440.0Hz 正弦波
- sample_96000_stereo.wav: 96000Hz, 2 聲道, 3秒, 440.0Hz 正弦波

以下由本機 ffmpeg 產生（P2-4 評分標籤測試用）：

- sample_44100_stereo.mp3: 44100Hz, 2 聲道, 1 秒, 440 Hz 正弦波，LAME 128 kbps，不含標籤（`ffmpeg -f lavfi -i sine=frequency=440:sample_rate=44100:duration=1 -ac 2 -c:a libmp3lame -b:a 128k -map_metadata -1 -write_xing 0 -id3v2_version 0`）
- sample_48000_stereo.opus: 48000Hz, 2 聲道, 2 秒, 440 Hz 正弦波，libopus 64 kbps（P3-2 測試轉出檔的標籤與封面用；`ffmpeg -f lavfi -i sine=frequency=440:duration=2:sample_rate=48000 -ac 2 -c:a libopus -b:a 64k`）
