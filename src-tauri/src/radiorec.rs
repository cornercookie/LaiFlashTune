//! 電台錄音與播放清單網址（P3-3）。
//!
//! - 播放清單網址（.pls、.m3u、.m3u8、.asx）：先下載（最多 64 KB），解析出真正的串流網址。HLS（m3u8 裡有 `#EXT-X-`）
//!   要讓 ffmpeg 自己連網，跟目前「只有 curl 連網、ffmpeg 只讀 pipe」的安全做法不合，先標成不支援。
//! - 錄音：curl 抓到的位元組先經過這裡的轉送執行緒再交給 ffmpeg 解碼；錄音時把同一份位元組原樣寫進檔案
//!   （mp3、aac 串流就是原樣保存，不重新編碼）。預審 #7 說 ffmpeg 的 tee 拿不到兩種輸出，所以在這裡分流。
//! - ICY 標題：要求 `Icy-MetaData: 1`，從回應標頭讀 `icy-metaint`，把夾在音訊裡的標題區塊拿掉再交給 ffmpeg 與錄音檔。
//!   標題換了可以切新檔（檔名用標題）；沒有標題就照時間切。
//! - 停止播放、切台、關程式時，轉送執行緒結束就把檔案關好。轉存其他格式在錄完之後用 ffmpeg 轉，成功才刪原檔。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};

// ---------------- 播放清單網址 ----------------

#[derive(Debug, Clone, PartialEq)]
pub enum Playlist {
    /// 解析出來的串流網址（第一個）
    Streams(Vec<String>),
    /// HLS，目前不支援
    Hls,
    /// 不是播放清單（直接當串流）
    NotPlaylist,
}

fn is_http(u: &str) -> bool {
    let u = u.trim();
    (u.starts_with("http://") || u.starts_with("https://")) && !u.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// 依網址的副檔名判斷是不是要先下載解析的播放清單。
pub fn looks_like_playlist(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    [".pls", ".m3u", ".m3u8", ".asx"].iter().any(|e| path.ends_with(e))
}

/// 解析播放清單內容。只收 http／https 網址，最多 20 個。
pub fn parse_playlist(text: &str) -> Playlist {
    let t = text.trim_start_matches('\u{feff}');
    let lower = t.to_ascii_lowercase();
    let mut urls = Vec::new();
    if lower.contains("#ext-x-") {
        return Playlist::Hls;
    }
    if lower.contains("[playlist]") || lower.lines().any(|l| l.trim_start().starts_with("file1=")) {
        // PLS：FileN=網址，照 N 排
        let mut v: Vec<(u32, String)> = Vec::new();
        for line in t.lines() {
            let l = line.trim();
            let Some((k, val)) = l.split_once('=') else { continue };
            let k = k.trim().to_ascii_lowercase();
            if let Some(n) = k.strip_prefix("file").and_then(|n| n.parse::<u32>().ok()) {
                if is_http(val) { v.push((n, val.trim().to_string())); }
            }
        }
        v.sort_by_key(|(n, _)| *n);
        urls = v.into_iter().map(|(_, u)| u).collect();
    } else if lower.contains("<asx") {
        // ASX：<ref href="..."/>
        let mut rest = t;
        while let Some(i) = rest.to_ascii_lowercase().find("<ref") {
            rest = &rest[i + 4..];
            let lower_rest = rest.to_ascii_lowercase();
            let Some(h) = lower_rest.find("href") else { break };
            let after = rest[h + 4..].trim_start();
            let Some(after) = after.strip_prefix('=') else { continue };
            let after = after.trim_start();
            let (q, body) = match after.chars().next() { Some(c @ ('"' | '\'')) => (c, &after[1..]), _ => continue };
            if let Some(end) = body.find(q) {
                let u = body[..end].replace("&amp;", "&");
                if is_http(&u) { urls.push(u); }
            }
        }
    } else {
        // M3U：不是 # 開頭的那幾行
        for line in t.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') { continue; }
            if is_http(l) { urls.push(l.to_string()); }
        }
    }
    urls.truncate(20);
    if urls.is_empty() { Playlist::NotPlaylist } else { Playlist::Streams(urls) }
}

/// 下載播放清單（最多 64 KB、10 秒），用 Windows 內建的 curl，跟播放用同一套限制。
fn fetch_small(url: &str) -> Result<String, String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let curl = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32").join("curl.exe")).ok_or("找不到系統的 curl")?;
    let mut cmd = std::process::Command::new(curl);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd.args(["-q", "--globoff", "--silent", "--fail", "--location", "--max-redirs", "5", "--connect-timeout", "10", "--max-time", "15",
        "--max-filesize", "65536", "--proto", "=http,https", "--proto-redir", "=http,https", "--url", url])
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).stdout(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl 開不起來：{e}"))?;
    let mut bytes = Vec::new();
    child.stdout.take().ok_or("沒有輸出")?.take(65_537).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() || bytes.is_empty() {
        return Err("播放清單下載失敗".into());
    }
    if bytes.len() > 65_536 {
        return Err("播放清單超過 64 KB".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// 網址的主機是不是本機或區網（只看字面：localhost、.local、私有／保留 IP）。用來擋外網清單導向內網。
pub(crate) fn is_local_host(url: &str) -> bool {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit_once('@').map(|x| x.1).unwrap_or(auth);
    let host = if let Some(h) = auth.strip_prefix('[') { h.split(']').next().unwrap_or("") } else { auth.split(':').next().unwrap_or("") };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || !host.contains('.') && !host.contains(':') {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified() || a.octets()[0] == 0 || (a.octets()[0] == 100 && (a.octets()[1] & 0xC0) == 64),
        Ok(std::net::IpAddr::V6(a)) => a.is_loopback() || a.is_unspecified() || (a.segments()[0] & 0xfe00) == 0xfc00 || (a.segments()[0] & 0xffc0) == 0xfe80
            || a.to_ipv4_mapped().is_some_and(|v| v.is_private() || v.is_loopback()),
        Err(_) => false,
    }
}

/// 網址是播放清單就下載解析（最多兩層），回傳真正的串流網址；不是就原樣回傳。
pub fn resolve(url: &str) -> Result<String, String> {
    let mut current = url.trim().to_string();
    if !is_http(&current) {
        return Err("只接受 http 或 https 網址".into());
    }
    for _ in 0..2 {
        if !looks_like_playlist(&current) {
            return Ok(current);
        }
        match parse_playlist(&fetch_small(&current)?) {
            Playlist::Streams(v) => {
                // 外網的播放清單不能把人導到本機或區網位址（例如路由器的管理頁）；本來就是區網的清單不限制
                if !is_local_host(&current) && is_local_host(&v[0]) {
                    return Err("播放清單指向本機或區網位址，不連過去".into());
                }
                current = v[0].clone()
            }
            Playlist::Hls => return Err("這是 HLS 串流（m3u8），目前還不支援：要讓 ffmpeg 自己連網，跟現在的安全做法不合".into()),
            Playlist::NotPlaylist => return Err("播放清單裡找不到 http／https 串流網址".into()),
        }
    }
    if looks_like_playlist(&current) { Err("播放清單套太多層".into()) } else { Ok(current) }
}

// ---------------- ICY 標頭與標題 ----------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamHead {
    pub metaint: Option<usize>,
    pub content_type: Option<String>,
    pub name: Option<String>,
}

/// curl `--include` 會把每一次回應（包含轉址）的標頭放在內容前面。讀完所有標頭區塊，回傳最後一個的資訊與剩下的內容。
/// `buf` 不夠時回傳 None（要再讀更多）。標頭最多 64 KB。
pub fn split_headers(buf: &[u8]) -> Option<Result<(StreamHead, usize), String>> {
    let mut pos = 0;
    let mut head = StreamHead::default();
    let mut any = false;
    // 最後一個標頭區塊的狀態碼。1xx、3xx（轉址）後面一定還有下一個回應的標頭，要等它讀進來：
    // curl 寫完 302 的標頭後才重新連線，第一次讀到的常常只有 302 那一段。
    let mut interim = false;
    loop {
        let rest = &buf[pos..];
        let starts = rest.starts_with(b"HTTP/") || rest.starts_with(b"ICY ");
        if !starts {
            if rest.len() < 5 && (!any || interim) {
                return if buf.len() > 64 * 1024 { Some(Err("回應標頭太大".into())) } else { None };
            }
            if interim {
                return Some(Err("轉址之後沒有收到電台的回應".into()));
            }
            return Some(if any { Ok((head, pos)) } else { Err("串流沒有回應標頭".into()) });
        }
        let Some(end) = find(rest, b"\r\n\r\n").map(|i| (i, 4)).or_else(|| find(rest, b"\n\n").map(|i| (i, 2))) else {
            return if buf.len() > 64 * 1024 { Some(Err("回應標頭太大".into())) } else { None };
        };
        let text = String::from_utf8_lossy(&rest[..end.0]);
        let status = text.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse::<u16>().ok()).unwrap_or(200);
        interim = (100..200).contains(&status) || (300..400).contains(&status);
        head = StreamHead::default();
        for line in text.lines().skip(1) {
            let Some((k, v)) = line.split_once(':') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "icy-metaint" => head.metaint = v.parse::<usize>().ok().filter(|n| *n > 0 && *n <= 1 << 20),
                "content-type" => head.content_type = Some(v.to_ascii_lowercase()),
                "icy-name" => head.name = Some(v.to_string()).filter(|s| !s.is_empty()),
                _ => {}
            }
        }
        any = true;
        pos += end.0 + end.1;
    }
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

/// 把夾在音訊裡的 ICY 標題區塊拿掉。每 `metaint` 個位元組後面有 1 個長度位元組（×16）與標題文字。
pub struct IcyStripper {
    metaint: usize,
    until_meta: usize,
    meta_left: Option<usize>,
    meta: Vec<u8>,
}

impl IcyStripper {
    pub fn new(metaint: usize) -> Self {
        IcyStripper { metaint, until_meta: metaint, meta_left: None, meta: Vec::new() }
    }

    /// 處理一段輸入：音訊放進 `audio`，每拿到一個完整的標題區塊就回傳解出來的 StreamTitle。
    pub fn feed(&mut self, mut input: &[u8], audio: &mut Vec<u8>) -> Vec<String> {
        let mut titles = Vec::new();
        while !input.is_empty() {
            match self.meta_left {
                None if self.until_meta > 0 => {
                    let n = self.until_meta.min(input.len());
                    audio.extend_from_slice(&input[..n]);
                    self.until_meta -= n;
                    input = &input[n..];
                }
                None => {
                    let len = input[0] as usize * 16;
                    input = &input[1..];
                    if len == 0 {
                        self.until_meta = self.metaint;
                    } else {
                        self.meta_left = Some(len);
                        self.meta.clear();
                    }
                }
                Some(left) => {
                    let n = left.min(input.len());
                    self.meta.extend_from_slice(&input[..n]);
                    input = &input[n..];
                    if n == left {
                        self.meta_left = None;
                        self.until_meta = self.metaint;
                        if let Some(t) = stream_title(&self.meta) { titles.push(t); }
                    } else {
                        self.meta_left = Some(left - n);
                    }
                }
            }
        }
        titles
    }
}

/// `StreamTitle='歌手 - 曲名';StreamUrl='...';` 取出標題。UTF-8 不合法就用 Latin-1。
pub fn stream_title(meta: &[u8]) -> Option<String> {
    let end = meta.iter().position(|b| *b == 0).unwrap_or(meta.len());
    let raw = &meta[..end];
    let text = match std::str::from_utf8(raw) { Ok(s) => s.to_string(), Err(_) => raw.iter().map(|b| *b as char).collect() };
    let start = text.find("StreamTitle='")? + "StreamTitle='".len();
    let rest = &text[start..];
    let stop = rest.find("';").unwrap_or_else(|| rest.rfind('\'').unwrap_or(rest.len()));
    let t: String = rest[..stop].chars().filter(|c| !c.is_control()).collect();
    let t = t.trim().to_string();
    if t.is_empty() { None } else { Some(t) }
}

pub fn ext_for(content_type: Option<&str>) -> &'static str {
    match content_type.unwrap_or("").split(';').next().unwrap_or("").trim() {
        "audio/mpeg" | "audio/mp3" | "audio/mpeg3" => "mp3",
        "audio/aac" | "audio/aacp" | "audio/x-aac" => "aac",
        "audio/ogg" | "application/ogg" | "audio/vorbis" | "audio/opus" => "ogg",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        _ => "mp3",
    }
}

// ---------------- 錄音 ----------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordOptions {
    pub output_dir: String,
    /// "none"、"title"（標題換了切新檔）、"minutes"（每 N 分鐘切一個）
    #[serde(default = "split_none")]
    pub split: String,
    #[serde(default)]
    pub minutes: Option<u32>,
    /// "raw"（原樣保存）或 flac、ogg、mp3、wav、wavpack（錄完再轉）
    #[serde(default = "raw")]
    pub format: String,
}
fn split_none() -> String { "none".into() }
fn raw() -> String { "raw".into() }

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordStatus {
    pub recording: bool,
    pub file: Option<String>,
    pub elapsed_ms: i64,
    pub bytes: u64,
    pub title: Option<String>,
    pub files: Vec<String>,
    pub message: Option<String>,
}

/// 依曲目分檔時每個檔至少錄幾秒；一次錄音最多幾個檔。測試裡不等。
const MIN_SPLIT_SECS: u64 = if cfg!(test) { 0 } else { 10 };
const MAX_FILES: usize = 500;

pub struct Recorder {
    min_split_secs: u64,
    opts: RecordOptions,
    dir: PathBuf,
    ext: &'static str,
    station: String,
    file: Option<(std::fs::File, PathBuf)>,
    started: Instant,
    file_started: Instant,
    bytes: u64,
    title: Option<String>,
    files: Vec<String>,
}

pub fn check_options(o: &RecordOptions) -> Result<(), String> {
    if !matches!(o.split.as_str(), "none" | "title" | "minutes") {
        return Err("分檔方式只能是不分、依曲目、依時間".into());
    }
    if o.split == "minutes" && !o.minutes.map(|m| (1..=600).contains(&m)).unwrap_or(false) {
        return Err("依時間分檔要填 1 到 600 分鐘".into());
    }
    if !matches!(o.format.as_str(), "raw" | "flac" | "ogg" | "mp3" | "wav" | "wavpack") {
        return Err("錄音格式只能是原樣保存、flac、ogg、mp3、wav、WavPack".into());
    }
    let d = Path::new(o.output_dir.trim());
    if o.output_dir.trim().is_empty() || !d.is_absolute() {
        return Err("錄音資料夾不存在".into());
    }
    // 先確認是本機磁碟（validate_local_path 在碰檔案系統之前就擋掉網路分享），再看資料夾在不在
    crate::open_with::validate_local_path(d).map_err(|_| "錄音資料夾要在本機磁碟上（不能是網路分享）".to_string())?;
    if !d.is_dir() {
        return Err("錄音資料夾不存在".into());
    }
    Ok(())
}

impl Recorder {
    pub fn new(opts: RecordOptions, station: &str, content_type: Option<&str>, title: Option<String>) -> Self {
        Recorder {
            min_split_secs: MIN_SPLIT_SECS,
            dir: PathBuf::from(opts.output_dir.trim()),
            opts,
            ext: ext_for(content_type),
            station: if station.trim().is_empty() { "電台".into() } else { station.trim().into() },
            file: None,
            started: Instant::now(),
            file_started: Instant::now(),
            bytes: 0,
            title,
            files: Vec::new(),
        }
    }

    fn open_new(&mut self) -> Result<(), String> {
        self.close();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let base = match (&self.opts.split[..], &self.title) {
            ("title", Some(t)) => format!("{stamp} {t}"),
            _ => format!("{stamp} {}", self.station),
        };
        let name = crate::batchtag::sanitize_component(&base);
        let mut path = self.dir.join(format!("{name}.{}", self.ext));
        let mut n = 2;
        while path.exists() {
            path = self.dir.join(format!("{name} ({n}).{}", self.ext));
            n += 1;
        }
        let f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| format!("建不了錄音檔：{e}"))?;
        self.files.push(path.to_string_lossy().into_owned());
        self.file = Some((f, path));
        self.file_started = Instant::now();
        Ok(())
    }

    /// 原樣保存只有 MP3、ADTS AAC 可以從任意位置切開；Ogg、FLAC、WAV 的第二段沒有檔頭，會播不了，所以不分檔。
    pub fn can_split(&self) -> bool {
        matches!(self.ext, "mp3" | "aac")
    }

    /// 標題換了。依曲目分檔時切新檔（第一次拿到標題前錄的那一段留在原本的檔）。
    pub fn on_title(&mut self, title: &str) -> Result<(), String> {
        let changed = self.title.as_deref() != Some(title);
        self.title = Some(title.to_string());
        // 標題換得太頻繁（惡意或出錯的電台）時不要切出一大堆小檔：每個檔至少錄 10 秒，總共最多 500 個檔
        let long_enough = self.file_started.elapsed().as_secs() >= self.min_split_secs && self.files.len() < MAX_FILES;
        if changed && self.opts.split == "title" && self.file.is_some() && self.can_split() && long_enough {
            self.open_new()?;
        }
        Ok(())
    }

    pub fn write(&mut self, audio: &[u8]) -> Result<(), String> {
        if audio.is_empty() { return Ok(()); }
        let rotate = self.opts.split == "minutes"
            && self.can_split()
            && self.file.is_some()
            && self.file_started.elapsed().as_secs() >= u64::from(self.opts.minutes.unwrap_or(60)) * 60;
        if self.file.is_none() || rotate {
            self.open_new()?;
        }
        let (f, _) = self.file.as_mut().unwrap();
        f.write_all(audio).map_err(|e| format!("寫錄音檔失敗：{e}"))?;
        self.bytes += audio.len() as u64;
        Ok(())
    }

    pub fn close(&mut self) {
        if let Some((mut f, _)) = self.file.take() {
            let _ = f.flush();
            let _ = f.sync_all();
        }
    }

    pub fn status(&self) -> RecordStatus {
        RecordStatus {
            recording: true,
            file: self.file.as_ref().map(|(_, p)| p.to_string_lossy().into_owned()),
            elapsed_ms: self.started.elapsed().as_millis() as i64,
            bytes: self.bytes,
            title: self.title.clone(),
            files: self.files.clone(),
            message: (self.opts.split != "none" && !self.can_split())
                .then(|| format!("這個電台是 {}，切開的檔案會播不了，所以不分檔", self.ext.to_uppercase())),
        }
    }

    pub fn files(&self) -> &[String] { &self.files }
    pub fn format(&self) -> &str { &self.opts.format }
}

impl Drop for Recorder {
    fn drop(&mut self) { self.close(); }
}

/// 目前的串流與錄音狀態。轉送執行緒每拿到一段就更新。
#[derive(Default)]
pub struct Live {
    pub head: StreamHead,
    pub title: Option<String>,
    pub station: String,
    /// 使用者按了錄音，等轉送執行緒接手
    pub pending: Option<RecordOptions>,
    pub recorder: Option<Recorder>,
    pub stop_requested: bool,
    pub last: RecordStatus,
    /// 串流正在跑（轉送執行緒活著）
    pub streaming: bool,
    /// 目前這條串流的編號；舊的轉送執行緒晚一點才結束時，不能動到新串流的狀態
    pub generation: u64,
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn live() -> &'static Mutex<Live> {
    static L: OnceLock<Mutex<Live>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Live::default()))
}

/// 錄完：關檔，要轉格式就在背景轉，轉成功才刪原樣保存的檔。回傳狀態說明。
fn finish(mut rec: Recorder, why: &str) -> RecordStatus {
    rec.close();
    let mut st = rec.status();
    st.recording = false;
    st.file = None;
    let files = rec.files().to_vec();
    let format = rec.format().to_string();
    st.message = Some(format!("{why}，錄了 {} 個檔案", files.len()));
    if format != "raw" && !files.is_empty() {
        st.message = Some(format!("{why}，錄了 {} 個檔案，正在轉成 {format}", files.len()));
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut failed = Vec::new();
            let target_ext = if format == "wavpack" { "wv" } else { format.as_str() };
            for f in &files {
                // 電台本身就是這個格式（例如 MP3 電台選「轉成 MP3」）：不用轉，原檔就是結果
                if Path::new(f).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(target_ext)) {
                    out.push(f.clone());
                    continue;
                }
                match transcode(f, &format) {
                    Ok(p) => { let _ = std::fs::remove_file(f); out.push(p); }
                    Err(e) => failed.push(format!("{f}：{e}")),
                }
            }
            let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
            let mut all: Vec<String> = out.clone();
            for f in files.iter().filter(|f| Path::new(f).exists()) {
                if !all.contains(f) { all.push(f.clone()); }
            }
            l.last.files = all;
            l.last.message = Some(if failed.is_empty() { format!("轉好了 {} 個檔案", out.len()) } else { format!("轉檔失敗（原檔保留）：{}", failed.join("；")) });
        });
    }
    st
}

pub fn transcode_args(input: &str, output: &str, format: &str) -> Vec<String> {
    let codec: &[&str] = match format {
        "flac" => &["-c:a", "flac"],
        "ogg" => &["-c:a", "libvorbis", "-q:a", "6"],
        "mp3" => &["-c:a", "libmp3lame", "-b:a", "320k"],
        "wav" => &["-c:a", "pcm_s16le"],
        _ => &["-c:a", "wavpack"],
    };
    let mut a: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-n", "-protocol_whitelist", "file,pipe", "-i"].iter().map(|s| s.to_string()).collect();
    a.push(input.into());
    a.push("-vn".into());
    a.extend(codec.iter().map(|s| s.to_string()));
    a.push(output.into());
    a
}

fn transcode(input: &str, format: &str) -> Result<String, String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let ext = if format == "wavpack" { "wv" } else { format };
    let out = Path::new(input).with_extension(ext);
    let ffmpeg = crate::tools::locate("ffmpeg.exe").map(|(p, _, _)| p).ok_or("找不到 ffmpeg")?;
    // 先用「只建新檔」佔住輸出檔名：已經有檔案就不轉；失敗時刪的一定是自己建的檔，不會刪到別人剛放的同名檔
    if crate::safefs::write_new(&out, b"").is_err() {
        return Err(format!("{} 已經有檔案", out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    }
    let mut cmd = std::process::Command::new(ffmpeg);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut args = transcode_args(input, &out.to_string_lossy(), format);
    // 輸出檔是剛剛自己佔的空檔，要覆蓋它
    if let Some(n) = args.iter().position(|a| a == "-n") { args[n] = "-y".into(); }
    let status = cmd.args(args).stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map_err(|e| { let _ = std::fs::remove_file(&out); e.to_string() })?;
    if status.success() && out.metadata().is_ok_and(|m| m.len() > 0) { Ok(out.to_string_lossy().into_owned()) } else { let _ = std::fs::remove_file(&out); Err("ffmpeg 轉檔失敗".into()) }
}

pub fn start_recording(opts: RecordOptions) -> Result<(), String> {
    check_options(&opts)?;
    let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
    if !l.streaming {
        return Err("先播一個電台再錄".into());
    }
    if l.recorder.is_some() || l.pending.is_some() {
        return Err("已經在錄了".into());
    }
    l.stop_requested = false;
    l.pending = Some(opts);
    Ok(())
}

pub fn stop_recording() -> RecordStatus {
    let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
    l.pending = None;
    if let Some(rec) = l.recorder.take() {
        let st = finish(rec, "已停止錄音");
        l.last = st.clone();
        return st;
    }
    l.last.clone()
}

/// 關閉程式時呼叫：把正在錄的檔案寫好關上。不轉檔（程式馬上要結束，轉到一半的檔沒有用），原檔保留。
pub fn stop_for_exit() {
    let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
    l.pending = None;
    if let Some(mut rec) = l.recorder.take() {
        rec.close();
    }
}

pub fn status() -> RecordStatus {
    let l = live().lock().unwrap_or_else(|e| e.into_inner());
    match &l.recorder {
        Some(r) => r.status(),
        // 按了開始、轉送執行緒還沒接手：算正在錄（不然畫面又出現「開始錄音」，再按會說已經在錄了）
        None if l.pending.is_some() => RecordStatus { recording: true, title: l.title.clone(), message: Some("準備開始錄音…".into()), ..Default::default() },
        None => { let mut s = l.last.clone(); s.title = l.title.clone(); s }
    }
}

/// 轉送執行緒：從 curl 讀，拿掉 ICY 標題，交給 ffmpeg 與錄音檔。結束時把錄音收好。
/// 開一條新串流的編號。要在啟動轉送執行緒「之前」配好（呼叫端），
/// 不然快速換台時，晚啟動的舊執行緒會拿到比較大的編號，把新串流的狀態蓋掉。
pub fn next_generation() -> u64 {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

pub fn relay(mut from: impl Read, mut to: impl Write, station: String, generation: u64) -> std::io::Result<()> {
    {
        let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = l.recorder.take() { l.last = finish(rec, "換台了"); }
        *l = Live { last: std::mem::take(&mut l.last), station, streaming: true, generation, ..Default::default() };
    }
    let result = relay_inner(&mut from, &mut to, generation);
    let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
    if l.generation != generation {
        return result;
    }
    l.streaming = false;
    l.pending = None;
    if let Some(rec) = l.recorder.take() {
        l.last = finish(rec, "串流結束");
    }
    result
}

fn relay_inner(from: &mut impl Read, to: &mut impl Write, generation: u64) -> std::io::Result<()> {
    let mut buf = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    // 先讀完標頭
    let head = loop {
        let n = from.read(&mut buf)?;
        if n == 0 { return Ok(()); }
        pending.extend_from_slice(&buf[..n]);
        match split_headers(&pending) {
            None => continue,
            Some(Err(e)) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            Some(Ok((h, used))) => { pending.drain(..used); break h; }
        }
    };
    {
        let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
        if l.generation == generation {
            if let Some(name) = &head.name { l.station = name.clone(); }
            l.head = head.clone();
        }
    }
    let mut strip = head.metaint.map(IcyStripper::new);
    let mut audio = Vec::with_capacity(buf.len());
    let mut first = Some(pending);
    loop {
        let chunk: Vec<u8> = match first.take() {
            Some(p) => p,
            None => {
                let n = from.read(&mut buf)?;
                if n == 0 { break; }
                buf[..n].to_vec()
            }
        };
        audio.clear();
        let titles = match strip.as_mut() { Some(s) => s.feed(&chunk, &mut audio), None => { audio.extend_from_slice(&chunk); Vec::new() } };
        to.write_all(&audio)?;
        let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
        if l.generation != generation { continue; }
        for t in &titles { l.title = Some(t.clone()); }
        if let Some(opts) = l.pending.take() {
            let ct = l.head.content_type.clone();
            l.recorder = Some(Recorder::new(opts, &l.station.clone(), ct.as_deref(), l.title.clone()));
        }
        let mut err = None;
        if let Some(rec) = l.recorder.as_mut() {
            for t in &titles { if let Err(e) = rec.on_title(t) { err = Some(e); } }
            if err.is_none() { if let Err(e) = rec.write(&audio) { err = Some(e); } }
        }
        if let Some(e) = err {
            if let Some(rec) = l.recorder.take() { l.last = finish(rec, &format!("錄音停了（{e}）")); }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_parse() {
        assert_eq!(parse_playlist("[playlist]\nNumberOfEntries=2\nFile2=http://b/2\nFile1=http://a/1\nTitle1=x\n"), Playlist::Streams(vec!["http://a/1".into(), "http://b/2".into()]));
        assert_eq!(parse_playlist("#EXTM3U\n#EXTINF:-1,站\nhttps://s.example/live.mp3\n"), Playlist::Streams(vec!["https://s.example/live.mp3".into()]));
        assert_eq!(parse_playlist("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nchunk.m3u8\n"), Playlist::Hls);
        assert_eq!(parse_playlist("<ASX version=\"3.0\"><Entry><Ref HREF = \"http://x/s?a=1&amp;b=2\" /></Entry></ASX>"), Playlist::Streams(vec!["http://x/s?a=1&b=2".into()]));
        assert_eq!(parse_playlist("file:///C:/x.mp3\nftp://h/x\n"), Playlist::NotPlaylist, "只收 http／https");
        assert!(looks_like_playlist("http://x/listen.pls?sid=1"));
        assert!(!looks_like_playlist("http://x/stream"));
    }

    #[test]
    fn local_hosts_are_recognised() {
        for u in ["http://localhost:8000/", "http://192.168.1.1/admin", "http://10.0.0.5", "http://127.0.0.1:80/x", "http://[::1]/", "http://router/", "http://nas.local/", "http://u:p@172.16.0.1/", "http://169.254.1.1/", "http://[fd00::1]/"] {
            assert!(is_local_host(u), "{u}");
        }
        for u in ["http://ice.example.com/live", "https://203.0.113.9:8443/s", "http://[2001:db8::1]/"] {
            assert!(!is_local_host(u), "{u}");
        }
    }

    #[test]
    fn headers_across_redirects_and_icy() {
        let raw = b"HTTP/1.1 302 Found\r\nLocation: http://b/\r\n\r\nICY 200 OK\r\nicy-name:\xe6\xb8\xac\xe8\xa9\xa6\r\ncontent-type: audio/mpeg\r\nicy-metaint: 8\r\n\r\nAUDIO";
        let (h, used) = split_headers(raw).unwrap().unwrap();
        assert_eq!(h.metaint, Some(8));
        assert_eq!(h.content_type.as_deref(), Some("audio/mpeg"));
        assert_eq!(h.name.as_deref(), Some("測試"));
        assert_eq!(&raw[used..], b"AUDIO");
        assert!(split_headers(b"HTTP/1.1 200 OK\r\nX: y").is_none(), "還沒讀完標頭");
        // 轉址：只讀到 302 那一段時要等，不能把下一個回應的標頭當成音訊
        let redirect = b"HTTP/1.1 302 Found\r\nLocation: http://b/\r\n\r\n";
        assert!(split_headers(redirect).is_none(), "302 之後還有標頭");
        assert!(split_headers(&[&redirect[..], b"HT"].concat()).is_none());
        let full = [&redirect[..], b"ICY 200 OK\r\nicy-metaint: 8\r\ncontent-type: audio/mpeg\r\n\r\nAUDIO"].concat();
        let (h, used) = split_headers(&full).unwrap().unwrap();
        assert_eq!(h.metaint, Some(8), "用最後一個回應的標頭");
        assert_eq!(&full[used..], b"AUDIO");
        assert!(split_headers(&[&redirect[..], b"garbage!"].concat()).unwrap().is_err());
        assert!(split_headers(b"\xff\xfb\x90\x00\x00\x00").unwrap().is_err(), "沒有標頭");
    }

    #[test]
    fn icy_stripper_removes_metadata_across_chunk_boundaries() {
        // metaint 4：AAAA [meta] BBBB [0] CCCC [meta2] DD
        let meta = b"StreamTitle='A - B';\0\0\0\0\0\0\0\0\0\0\0\0"; // 32 bytes
        assert_eq!(meta.len(), 32);
        let meta2 = b"StreamTitle='\xe6\xad\x8c';StreamUrl='';"; // 31 -> pad to 32
        let mut m2 = meta2.to_vec(); m2.resize(32, 0);
        let mut stream = Vec::new();
        stream.extend_from_slice(b"AAAA"); stream.push(2); stream.extend_from_slice(meta);
        stream.extend_from_slice(b"BBBB"); stream.push(0);
        stream.extend_from_slice(b"CCCC"); stream.push(2); stream.extend_from_slice(&m2);
        stream.extend_from_slice(b"DD");
        for step in [1usize, 3, 7, 100] {
            let mut s = IcyStripper::new(4);
            let mut audio = Vec::new();
            let mut titles = Vec::new();
            for c in stream.chunks(step) { titles.extend(s.feed(c, &mut audio)); }
            assert_eq!(audio, b"AAAABBBBCCCCDD", "step {step}");
            assert_eq!(titles, vec!["A - B".to_string(), "歌".to_string()], "step {step}");
        }
        assert_eq!(stream_title(b"StreamTitle='Caf\xe9';"), Some("Café".into()), "Latin-1");
        assert_eq!(stream_title(b"StreamTitle='';"), None);
    }

    #[test]
    fn relay_records_raw_bytes_and_splits_by_title() {
        let dir = tempfile::tempdir().unwrap();
        let opts = RecordOptions { output_dir: dir.path().to_string_lossy().into_owned(), split: "title".into(), minutes: None, format: "raw".into() };
        assert!(check_options(&opts).is_ok());
        let mut m = |t: &str| { let mut v = format!("StreamTitle='{t}';").into_bytes(); let n = (v.len() + 15) / 16; v.resize(n * 16, 0); let mut out = vec![n as u8]; out.extend(v); out };
        let mut body = b"HTTP/1.1 200 OK\r\ncontent-type: audio/aacp\r\nicy-metaint: 4\r\n\r\n".to_vec();
        body.extend_from_slice(b"1111"); body.extend(m("曲一"));
        body.extend_from_slice(b"2222"); body.extend(m("曲二"));
        body.extend_from_slice(b"3333"); body.push(0);
        // 用一個會在第一段之後開始錄音的讀取器
        struct Slow { data: Vec<u8>, pos: usize, opts: Option<RecordOptions> }
        impl Read for Slow {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos >= self.data.len() { return Ok(0); }
                if self.pos > 0 { if let Some(o) = self.opts.take() { start_recording(o).unwrap(); } }
                let n = 9.min(buf.len()).min(self.data.len() - self.pos);
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        let mut sink = Vec::new();
        relay(Slow { data: body, pos: 0, opts: Some(opts) }, &mut sink, "測試台".into(), next_generation()).unwrap();
        assert_eq!(sink, b"111122223333", "交給 ffmpeg 的不含標題區塊");
        let st = status();
        assert!(!st.recording);
        let files = st.files.clone();
        assert!(files.len() >= 2, "標題換了要切檔：{files:?}");
        assert!(files.iter().all(|f| f.ends_with(".aac")), "{files:?}");
        let all: Vec<u8> = files.iter().flat_map(|f| std::fs::read(f).unwrap()).collect();
        assert!(b"111122223333".ends_with(&all), "錄到的是原樣的音訊位元組：{:?}", String::from_utf8_lossy(&all));
        assert!(files.iter().any(|f| f.contains("曲二")), "檔名用標題：{files:?}");
        assert!(start_recording(RecordOptions { output_dir: dir.path().to_string_lossy().into_owned(), split: "none".into(), minutes: None, format: "raw".into() }).is_err(), "沒在播就不能錄");
    }

    #[test]
    fn ogg_flac_wav_streams_are_not_split() {
        let dir = tempfile::tempdir().unwrap();
        let opts = RecordOptions { output_dir: dir.path().to_string_lossy().into_owned(), split: "title".into(), minutes: None, format: "raw".into() };
        let mut r = Recorder::new(opts.clone(), "台", Some("audio/ogg"), None);
        r.write(b"OggS....").unwrap();
        r.on_title("曲二").unwrap();
        r.write(b"more").unwrap();
        assert_eq!(r.files().len(), 1, "Ogg 不能從中間切開");
        assert!(r.status().message.unwrap().contains("OGG"));
        let mut m = Recorder::new(opts, "台", Some("audio/mpeg"), None);
        m.write(b"x").unwrap();
        m.on_title("曲二").unwrap();
        assert_eq!(m.files().len(), 2, "MP3 照樣依曲目切");
        // 標題換得太快（不到最短時間）就不切
        m.min_split_secs = 3600;
        m.on_title("曲三").unwrap();
        assert_eq!(m.files().len(), 2, "太短不切");
        assert!(m.status().message.is_none());
        r.close();
        m.close();
    }

    #[test]
    fn transcode_args_are_local_only_and_no_overwrite() {
        let a = transcode_args("in.mp3", "out.flac", "flac").join(" ");
        assert!(a.contains("-n -protocol_whitelist file,pipe -i in.mp3 -vn -c:a flac out.flac"), "{a}");
    }
}
