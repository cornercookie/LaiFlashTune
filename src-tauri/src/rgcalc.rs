//! ReplayGain 計算（P3-1 D）：EBU R128／ITU-R BS.1770-4 響度，參考 −18 LUFS（ReplayGain 2.0），峰值用取樣峰值。
//!
//! 自己實作，不加新套件：K 加權（高架濾波＋RLB 高通，係數依取樣率計算）、400 ms 區塊、75% 重疊、
//! −70 LUFS 絕對門檻與 −10 LU 相對門檻。專輯響度把整張專輯所有區塊放在一起算門檻。
//! 寫入的標籤就是 P1-1 掃描時讀的那組：REPLAYGAIN_TRACK_GAIN／PEAK、REPLAYGAIN_ALBUM_GAIN／PEAK
//! （ID3 TXXX、Vorbis、APE、MP4 freeform）；Opus 另外寫 R128_TRACK_GAIN／R128_ALBUM_GAIN（Q7.8，對 −23 LUFS）。

use lofty::{ItemKey, Tag};
use serde::{Deserialize, Serialize};

pub const REFERENCE_LUFS: f64 = -18.0;

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 3],
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        // 轉置直接二型
        let y = self.b[0] * x + self.z1;
        self.z1 = self.b[1] * x - self.a[1] * y + self.z2;
        self.z2 = self.b[2] * x - self.a[2] * y;
        y
    }
}

/// K 加權濾波器（BS.1770-4），係數依 libebur128 的公式從取樣率算出，不是只有 48 kHz 的表。
fn k_filters(rate: f64) -> (Biquad, Biquad) {
    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (std::f64::consts::PI * f0 / rate).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0],
        a: [1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z1: 0.0,
        z2: 0.0,
    };
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (std::f64::consts::PI * f0 / rate).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z1: 0.0,
        z2: 0.0,
    };
    (shelf, hp)
}

fn channel_weight(channels: usize, ch: usize) -> f64 {
    match (channels, ch) {
        // 5.1（WAVE 順序 L R C LFE Ls Rs）：LFE 不算，環繞 1.41
        (6, 3) => 0.0,
        (6, 4) | (6, 5) => 1.41,
        (5, 3) | (5, 4) => 1.41,
        _ => 1.0,
    }
}

/// 一首歌的響度量測。區塊能量另外留著，專輯可以合起來算門檻。
pub struct Meter {
    rate: u32,
    channels: usize,
    filters: Vec<(Biquad, Biquad)>,
    hop: usize,
    hop_pos: usize,
    hop_energy: f64,
    hops: Vec<f64>,
    pub peak: f64,
}

impl Meter {
    pub fn new(rate: u32, channels: usize) -> Self {
        let (a, b) = k_filters(rate as f64);
        Meter {
            rate,
            channels: channels.max(1),
            filters: vec![(a, b); channels.max(1)],
            hop: (rate as usize / 10).max(1),
            hop_pos: 0,
            hop_energy: 0.0,
            hops: Vec::new(),
            peak: 0.0,
        }
    }

    pub fn rate(&self) -> u32 { self.rate }
    pub fn channels(&self) -> usize { self.channels }

    /// 餵交錯排列的樣本（長度要是聲道數的倍數）。
    pub fn push(&mut self, interleaved: &[f32]) {
        for frame in interleaved.chunks_exact(self.channels) {
            let mut e = 0.0;
            for (c, &s) in frame.iter().enumerate() {
                let x = s as f64;
                self.peak = self.peak.max(x.abs());
                let (f1, f2) = &mut self.filters[c];
                let y = f2.run(f1.run(x));
                e += channel_weight(self.channels, c) * y * y;
            }
            self.hop_energy += e;
            self.hop_pos += 1;
            if self.hop_pos == self.hop {
                self.hops.push(self.hop_energy / self.hop as f64);
                self.hop_energy = 0.0;
                self.hop_pos = 0;
            }
        }
    }

    /// 400 ms 區塊（4 個 100 ms 小段的平均），每 100 ms 一塊。
    pub fn blocks(&self) -> Vec<f64> {
        if self.hops.len() < 4 {
            return Vec::new();
        }
        self.hops.windows(4).map(|w| w.iter().sum::<f64>() / 4.0).collect()
    }
}

fn lufs(z: f64) -> f64 {
    -0.691 + 10.0 * z.log10()
}

/// 有門檻的整體響度（LUFS）。區塊不夠或全部被絕對門檻擋掉回 None。
pub fn gated_loudness(blocks: &[f64]) -> Option<f64> {
    let abs: Vec<f64> = blocks.iter().copied().filter(|z| *z > 0.0 && lufs(*z) > -70.0).collect();
    if abs.is_empty() {
        return None;
    }
    let rel_gate = lufs(abs.iter().sum::<f64>() / abs.len() as f64) - 10.0;
    let kept: Vec<f64> = abs.into_iter().filter(|z| lufs(*z) > rel_gate).collect();
    if kept.is_empty() {
        return None;
    }
    Some(lufs(kept.iter().sum::<f64>() / kept.len() as f64))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Gain {
    pub loudness: f64,
    pub gain_db: f64,
    pub peak: f64,
}

pub fn gain_for(loudness: f64, peak: f64) -> Gain {
    Gain { loudness, gain_db: REFERENCE_LUFS - loudness, peak }
}

/// 量一首歌（或 CUE 分軌的一段）。回傳 (結果, 區塊能量)。
pub fn measure(path: &str, start_ms: i64, len_ms: i64) -> Result<(Gain, Vec<f64>), String> {
    let mut meter: Option<Meter> = None;
    crate::analysis::for_each_chunk(path, start_ms, len_ms, |buf, ch, rate| {
        let m = meter.get_or_insert_with(|| Meter::new(rate, ch));
        if m.channels() == ch && m.rate() == rate {
            m.push(buf);
        }
    })?;
    let m = meter.ok_or("沒有解出樣本")?;
    let blocks = m.blocks();
    let loud = gated_loudness(&blocks).ok_or("太短或太安靜，量不出響度")?;
    Ok((gain_for(loud, m.peak), blocks))
}

/// 專輯：所有區塊合起來算門檻，峰值取最大。
pub fn album_gain(tracks: &[(Gain, Vec<f64>)]) -> Option<Gain> {
    let all: Vec<f64> = tracks.iter().flat_map(|(_, b)| b.iter().copied()).collect();
    let loud = gated_loudness(&all)?;
    let peak = tracks.iter().map(|(g, _)| g.peak).fold(0.0, f64::max);
    Some(gain_for(loud, peak))
}

fn is_opus(path: &str) -> bool {
    std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("opus")).unwrap_or(false)
}

fn set(tag: &mut Tag, key: ItemKey, mp4_name: &str, value: Option<String>) {
    let key = if tag.tag_type() == lofty::TagType::MP4ilst {
        ItemKey::Unknown(format!("----:com.apple.iTunes:{mp4_name}"))
    } else {
        key
    };
    match value {
        Some(v) => { tag.insert_text(key, v); }
        None => tag.remove_key(&key),
    }
}

/// 寫 ReplayGain 標籤。`album` 是 None 時移除專輯值（只算單首時不留舊的專輯值，避免兩組對不上）。
pub fn write_tags(path: &str, track: &Gain, album: Option<&Gain>) -> Result<(), String> {
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("讀取標籤失敗：{e}"))?;
    if tagged.primary_tag().is_none() {
        let kind = tagged.primary_tag_type();
        tagged.insert_tag(Tag::new(kind));
    }
    let opus = is_opus(path);
    if tagged.primary_tag_type() == lofty::TagType::ID3v2 {
        return write_id3v2(path, tagged.primary_tag().cloned().unwrap_or_else(|| Tag::new(lofty::TagType::ID3v2)), track, album);
    }
    let tag = tagged.primary_tag_mut().ok_or("這個檔案沒有可寫入的標籤")?;
    set(tag, ItemKey::ReplayGainTrackGain, "REPLAYGAIN_TRACK_GAIN", Some(format!("{:.2} dB", track.gain_db)));
    set(tag, ItemKey::ReplayGainTrackPeak, "REPLAYGAIN_TRACK_PEAK", Some(format!("{:.6}", track.peak)));
    set(tag, ItemKey::ReplayGainAlbumGain, "REPLAYGAIN_ALBUM_GAIN", album.map(|a| format!("{:.2} dB", a.gain_db)));
    set(tag, ItemKey::ReplayGainAlbumPeak, "REPLAYGAIN_ALBUM_PEAK", album.map(|a| format!("{:.6}", a.peak)));
    if opus {
        // RFC 7845：Q7.8，對 −23 LUFS（比 −18 低 5 dB）
        let q78 = |db: f64| ((db - 5.0) * 256.0).round().clamp(-32768.0, 32767.0) as i32;
        set(tag, ItemKey::Unknown("R128_TRACK_GAIN".into()), "R128_TRACK_GAIN", Some(q78(track.gain_db).to_string()));
        set(tag, ItemKey::Unknown("R128_ALBUM_GAIN".into()), "R128_ALBUM_GAIN", album.map(|a| q78(a.gain_db).to_string()));
    }
    tagged.save_to_path(path).map_err(|e| format!("寫入失敗：{e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RgRow {
    pub song_id: i64,
    pub name: String,
    pub track: Option<Gain>,
    pub album: Option<Gain>,
    /// 算不出來或寫不進去的原因
    pub error: Option<String>,
    pub written: bool,
}

/// 依專輯（專輯歌手或歌手＋專輯名稱，不分大小寫）分組；沒有專輯名稱的歌各自一組（不算專輯值）。
pub fn album_key(song: &crate::models::Song) -> Option<String> {
    let album = song.album.as_deref().unwrap_or("").trim().to_lowercase();
    if album.is_empty() {
        return None;
    }
    let who = song.album_artist.as_deref().filter(|a| !a.trim().is_empty()).or(song.artist.as_deref()).unwrap_or("").trim().to_lowercase();
    Some(format!("{who}\u{1f}{album}"))
}

/// 算一批歌。`with_album` 時同一張專輯的歌一起算專輯值。CUE 分軌只量自己那一段。
pub fn compute(songs: &[crate::models::Song], with_album: bool) -> Vec<(crate::models::Song, RgRow, Vec<f64>)> {
    let mut out = Vec::new();
    for song in songs {
        let name = song.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| song.path.clone());
        let (path, start, len) = match &song.file_path {
            Some(fp) => {
                let st = song.start_ms.max(0);
                let end = if song.end_ms > st { song.end_ms } else { 0 };
                (fp.clone(), st, if end > 0 { end - st } else { 0 })
            }
            None => (song.path.clone(), 0, 0),
        };
        let mut row = RgRow { song_id: song.id, name, track: None, album: None, error: None, written: false };
        let mut blocks = Vec::new();
        match measure(&path, start, len) {
            Ok((g, b)) => { row.track = Some(g); blocks = b; }
            Err(e) => row.error = Some(e),
        }
        out.push((song.clone(), row, blocks));
    }
    if with_album {
        let mut groups: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
        for (i, (song, row, _)) in out.iter().enumerate() {
            if row.track.is_some() {
                if let Some(k) = album_key(song) {
                    groups.entry(k).or_default().push(i);
                }
            }
        }
        for idx in groups.values() {
            let parts: Vec<(Gain, Vec<f64>)> = idx.iter().map(|&i| (out[i].1.track.unwrap(), out[i].2.clone())).collect();
            if let Some(a) = album_gain(&parts) {
                for &i in idx {
                    out[i].1.album = Some(a);
                }
            }
        }
    }
    out
}

/// ID3v2 要寫成 TXXX（描述＝REPLAYGAIN_TRACK_GAIN 等）。lofty 0.9 從通用標籤轉換時會把這幾個鍵當成
/// 不合法的影格 ID 而寫入失敗，所以這裡直接組 ID3v2 標籤：其他欄位照通用標籤轉換，ReplayGain 另外插 TXXX。
fn write_id3v2(path: &str, mut generic: Tag, track: &Gain, album: Option<&Gain>) -> Result<(), String> {
    use lofty::id3::v2::{EncodedTextFrame, Frame, FrameFlags, FrameValue, ID3v2Tag};
    use lofty::TagExt;
    for k in [ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak, ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak] {
        generic.remove_key(&k);
    }
    let mut id3: ID3v2Tag = generic.into();
    let mut put = |desc: &str, value: String| -> Result<(), String> {
        let frame = Frame::new(
            "TXXX",
            FrameValue::UserText(EncodedTextFrame { encoding: lofty::TextEncoding::UTF8, description: desc.into(), content: value }),
            FrameFlags::default(),
        ).map_err(|e| e.to_string())?;
        id3.insert(frame);
        Ok(())
    };
    put("REPLAYGAIN_TRACK_GAIN", format!("{:.2} dB", track.gain_db))?;
    put("REPLAYGAIN_TRACK_PEAK", format!("{:.6}", track.peak))?;
    if let Some(a) = album {
        put("REPLAYGAIN_ALBUM_GAIN", format!("{:.2} dB", a.gain_db))?;
        put("REPLAYGAIN_ALBUM_PEAK", format!("{:.6}", a.peak))?;
    }
    id3.save_to_path(path).map_err(|e| format!("寫入失敗：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 跟 python 產生器相同的整數序列（見 tests/fixtures/rg/README.md）：xorshift64 白噪音，振幅 1/8，加上週期 48 樣本的三角波。
    pub fn gen_i16(n_frames: usize, channels: usize, seed: u64, noise_shift: u32, tri_amp: i32) -> Vec<i16> {
        let mut x = seed;
        let mut out = Vec::with_capacity(n_frames * channels);
        for i in 0..n_frames {
            let phase = (i % 48) as i32;
            let tri = if phase < 24 { -tri_amp + phase * tri_amp / 12 } else { tri_amp - (phase - 24) * tri_amp / 12 };
            for _ in 0..channels {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let noise = ((x >> 48) as i64 - 32768) >> noise_shift; // -32768..32767 右移
                let v = (noise + tri as i64).clamp(-32768, 32767) as i16;
                out.push(v);
            }
        }
        out
    }

    fn measure_i16(samples: &[i16], rate: u32, ch: usize) -> (Gain, Vec<f64>) {
        let mut m = Meter::new(rate, ch);
        let f: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
        m.push(&f);
        let b = m.blocks();
        (gain_for(gated_loudness(&b).unwrap(), m.peak), b)
    }

    // 參考值：同一組樣本存成 WAV 後用 ffmpeg 6.1.1 的 ebur128 濾波器量（integrated loudness，取到 0.1 LU），
    // 指令與產生器在 tests/fixtures/rg/README.md。完成條件是相差 0.1 dB 以內。
    const REF_A_48K: f64 = REF_VALUES[0];
    const REF_B_44K: f64 = REF_VALUES[1];
    const REF_ALBUM: f64 = REF_VALUES[2];
    const REF_MONO: f64 = REF_VALUES[3];
    include!("../tests/fixtures/rg/reference.rs");

    #[test]
    fn loudness_matches_ffmpeg_ebur128_within_0_1() {
        let a = gen_i16(48000 * 8, 2, 0x9E3779B97F4A7C15, 3, 4000);
        let (ga, _) = measure_i16(&a, 48000, 2);
        assert!((ga.loudness - REF_A_48K).abs() <= 0.1, "48k 立體聲：{} vs ffmpeg {}", ga.loudness, REF_A_48K);
        let b = gen_i16(44100 * 8, 2, 12345, 5, 9000);
        let (gb, _) = measure_i16(&b, 44100, 2);
        assert!((gb.loudness - REF_B_44K).abs() <= 0.1, "44.1k 立體聲：{} vs ffmpeg {}", gb.loudness, REF_B_44K);
        let m = gen_i16(48000 * 6, 1, 777, 4, 0);
        let (gm, _) = measure_i16(&m, 48000, 1);
        assert!((gm.loudness - REF_MONO).abs() <= 0.1, "單聲道：{} vs ffmpeg {}", gm.loudness, REF_MONO);
        // 專輯：A 與另一段較小聲的 48k 立體聲接在一起
        let quiet = gen_i16(48000 * 5, 2, 4242, 4, 2000);
        let (gq, bq) = measure_i16(&quiet, 48000, 2);
        let (_, ba) = measure_i16(&a, 48000, 2);
        let album = album_gain(&[(ga, ba), (gq, bq)]).unwrap();
        assert!((album.loudness - REF_ALBUM).abs() <= 0.1, "專輯：{} vs ffmpeg {}", album.loudness, REF_ALBUM);
        assert!((album.gain_db - (REFERENCE_LUFS - album.loudness)).abs() < 1e-9);
        assert!(album.peak >= ga.peak && album.peak >= gq.peak);
    }

    #[test]
    fn album_grouping_and_compute_on_fixtures() {
        let s = |id: i64, path: &str, artist: &str, aa: Option<&str>, album: &str| crate::models::Song {
            id, path: path.into(), artist: Some(artist.into()), album_artist: aa.map(String::from), album: Some(album.into()), ..Default::default()
        };
        assert_eq!(album_key(&s(1, "a", "X", None, "Hits")), album_key(&s(2, "b", "x", None, "hits")));
        assert_ne!(album_key(&s(1, "a", "X", None, "Hits")), album_key(&s(2, "b", "Y", None, "Hits")));
        assert_eq!(album_key(&s(1, "a", "Y", Some("X"), "Hits")), album_key(&s(2, "b", "Z", Some("x"), "Hits")), "專輯歌手優先");
        assert_eq!(album_key(&s(1, "a", "X", None, "  ")), None);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats");
        let songs = vec![
            s(1, &dir.join("sample_44100_stereo.flac").to_string_lossy(), "X", None, "A"),
            s(2, &dir.join("sample_44100_stereo.mp3").to_string_lossy(), "X", None, "A"),
            s(3, &dir.join("missing.flac").to_string_lossy(), "X", None, "A"),
        ];
        let out = compute(&songs, true);
        assert!(out[0].1.track.is_some() && out[1].1.track.is_some());
        assert!(out[2].1.error.is_some(), "讀不到的檔案要寫原因");
        let album = out[0].1.album.expect("同專輯");
        assert_eq!(Some(album), out[1].1.album);
        assert!(out[2].1.album.is_none());
    }

    #[test]
    fn silence_and_short_audio_have_no_loudness() {
        let mut m = Meter::new(48000, 2);
        m.push(&vec![0.0; 48000 * 2 * 2]);
        assert_eq!(gated_loudness(&m.blocks()), None);
        let mut m = Meter::new(48000, 2);
        m.push(&vec![0.5; 4800 * 2 * 3]); // 300 ms
        assert!(m.blocks().is_empty());
    }

    #[test]
    fn tags_round_trip_through_p1_1_scanner_keys() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["sample_44100_stereo.mp3", "sample_44100_stereo.flac"] {
            let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats").join(name);
            let p = dir.path().join(name);
            std::fs::copy(&src, &p).unwrap();
            let p = p.to_string_lossy().into_owned();
            let (g, _) = measure(&p, 0, 0).unwrap();
            assert!(g.loudness.is_finite() && g.peak > 0.0 && g.peak <= 1.01, "{name}: {g:?}");
            write_tags(&p, &g, Some(&gain_for(-20.0, 0.9))).unwrap();
            let tagged = lofty::read_from_path(&p).unwrap();
            let t = tagged.primary_tag().unwrap();
            let got = t.get_string(&ItemKey::ReplayGainTrackGain).unwrap();
            assert_eq!(got, format!("{:.2} dB", g.gain_db), "{name}");
            assert_eq!(t.get_string(&ItemKey::ReplayGainAlbumGain), Some("2.00 dB"), "{name}");
            // 只算單首：專輯值要清掉
            write_tags(&p, &g, None).unwrap();
            let tagged = lofty::read_from_path(&p).unwrap();
            assert_eq!(tagged.primary_tag().unwrap().get_string(&ItemKey::ReplayGainAlbumGain), None, "{name}");
        }
    }
}
