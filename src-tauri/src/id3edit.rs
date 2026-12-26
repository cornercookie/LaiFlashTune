//! 直接改 ID3v2 標籤的影格（MP3、WAV、AIFF、ADTS AAC）。
//!
//! 為什麼不用 lofty 0.9 的通用 `Tag`：通用 Tag 寫回 ID3v2 時會
//! - 把「3/12」拆成兩個 TRCK，重讀後音軌號變成 12；
//! - 把文字裡的「/」當分隔符號切成好幾個影格，「AC/DC」重讀後只剩「DC」；
//! - 丟掉描述不是 4 個字的 TXXX、把 COMM／USLT 的語言與描述改掉；
//! - 遇到 TXXX:REPLAYGAIN_* 整次存檔失敗（轉成不合法的影格 ID）；
//! - 年份（TDRC）沒有對應，寫不進去。
//!
//! 這裡讀出具體的 `ID3v2Tag`，只換要改的影格，其他影格原樣寫回。
//! 只寫 ID3v2：檔案裡如果另外有 ID3v1，ID3v1 保持原樣（多數播放器以 ID3v2 為準）。

use lofty::id3::v2::{EncodedTextFrame, Frame, FrameFlags, FrameValue, ID3v2Tag, LanguageFrame, Popularimeter};
use lofty::{AudioFile, FileType, ParseOptions, Picture, PictureType, TagExt, TextEncoding};

/// 這個檔案的主要標籤是不是 ID3v2。
pub fn is_id3v2_file(path: &str) -> bool {
    file_type(path).is_some_and(|t| matches!(t, FileType::MPEG | FileType::WAV | FileType::AIFF | FileType::AAC))
}

fn file_type(path: &str) -> Option<FileType> {
    lofty::Probe::open(path).ok()?.guess_file_type().ok()?.file_type()
}

/// 讀檔案的 ID3v2 標籤；沒有就回 None。
pub fn load(path: &str) -> Result<Option<ID3v2Tag>, String> {
    let ft = file_type(path).ok_or("看不出這是什麼音訊檔")?;
    let mut f = std::fs::File::open(path).map_err(|e| format!("開不了檔案：{e}"))?;
    let opts = ParseOptions::new().read_properties(false);
    let err = |e: lofty::LoftyError| format!("讀取標籤失敗：{e}");
    Ok(match ft {
        FileType::MPEG => lofty::mpeg::MPEGFile::read_from(&mut f, opts).map_err(err)?.id3v2().cloned(),
        FileType::WAV => lofty::iff::wav::WavFile::read_from(&mut f, opts).map_err(err)?.id3v2().cloned(),
        FileType::AIFF => lofty::iff::aiff::AiffFile::read_from(&mut f, opts).map_err(err)?.id3v2().cloned(),
        FileType::AAC => lofty::aac::AACFile::read_from(&mut f, opts).map_err(err)?.id3v2().cloned(),
        _ => return Err("這個檔案不是用 ID3v2 標籤".into()),
    })
}

/// 讀出標籤、交給 `f` 改、寫回檔案（只寫 ID3v2）。沒有標籤就建一個新的。
pub fn modify(path: &str, f: impl FnOnce(&mut ID3v2Tag) -> Result<(), String>) -> Result<(), String> {
    let mut tag = load(path)?.unwrap_or_default();
    f(&mut tag)?;
    // 寫在複本上，成功才換掉原檔（lofty 是截斷再整份寫回，中途失敗原檔會毀）
    crate::safefs::edit_in_copy(std::path::Path::new(path), |tmp| tag.save_to_path(tmp).map_err(|e| format!("寫入標籤失敗：{e}")))
}

// ---------- 讀 ----------

/// 文字影格的原文。ID3v2.4 的多值用 \0 分隔，顯示成「 / 」。
pub fn text(tag: &ID3v2Tag, id: &str) -> String {
    match tag.get(id).map(|f| f.content()) {
        Some(FrameValue::Text { value, .. }) => value.trim_end_matches('\0').replace('\0', " / "),
        _ => String::new(),
    }
}

/// 「3/12」這種號碼／總數影格。
pub fn pair(tag: &ID3v2Tag, id: &str) -> (Option<i32>, Option<i32>) {
    let raw = text(tag, id);
    let mut it = raw.splitn(2, '/');
    let n = it.next().and_then(|v| v.trim().parse::<i32>().ok()).filter(|v| *v > 0);
    let t = it.next().and_then(|v| v.trim().parse::<i32>().ok()).filter(|v| *v > 0);
    (n, t)
}

/// 年份：TDRC（ID3v2.3 的 TYER 讀進來時 lofty 會升級成 TDRC），取開頭四位數。
pub fn year(tag: &ID3v2Tag) -> Option<i32> {
    let raw = text(tag, "TDRC");
    let digits: String = raw.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 { return None; }
    digits[..4].parse::<i32>().ok().filter(|n| *n > 0)
}

fn language_frames<'a>(tag: &'a ID3v2Tag, id: &'a str) -> impl Iterator<Item = &'a LanguageFrame> + 'a {
    tag.iter().filter(move |f| f.id_str() == id).filter_map(|f| match f.content() {
        FrameValue::Comment(l) | FrameValue::UnSyncText(l) => Some(l),
        _ => None,
    })
}

/// 沒有描述的那個 COMM（iTunNORM 這類有描述的是程式用的，不是使用者的註解）。
pub fn comment(tag: &ID3v2Tag) -> String {
    language_frames(tag, "COMM").find(|l| l.description.is_empty()).map(|l| l.content.clone()).unwrap_or_default()
}

pub fn lyrics(tag: &ID3v2Tag) -> String {
    let all: Vec<&LanguageFrame> = language_frames(tag, "USLT").collect();
    all.iter().find(|l| l.description.is_empty()).or(all.first()).map(|l| l.content.clone()).unwrap_or_default()
}

pub fn user_text(tag: &ID3v2Tag, description: &str) -> Option<String> {
    tag.iter().find_map(|f| match f.content() {
        FrameValue::UserText(t) if f.id_str() == "TXXX" && t.description.eq_ignore_ascii_case(description) => Some(t.content.clone()),
        _ => None,
    })
}

pub fn pictures(tag: &ID3v2Tag) -> Vec<&Picture> {
    tag.iter().filter_map(|f| match f.content() {
        FrameValue::Picture { picture, .. } => Some(picture),
        _ => None,
    }).collect()
}

pub fn popm(tag: &ID3v2Tag, email: &str) -> Option<u8> {
    tag.iter().find_map(|f| match f.content() {
        FrameValue::Popularimeter(p) if p.email == email => Some(p.rating),
        _ => None,
    })
}

// ---------- 寫 ----------

fn frame(id: &str, value: FrameValue) -> Result<Frame, String> {
    Frame::new(id, value, FrameFlags::default()).map_err(|e| format!("影格 {id} 寫不進去：{e}"))
}

/// 設定文字影格；空字串＝移除。
pub fn set_text(tag: &mut ID3v2Tag, id: &str, value: &str) -> Result<(), String> {
    tag.remove(id);
    if !value.trim().is_empty() {
        tag.insert(frame(id, FrameValue::Text { encoding: TextEncoding::UTF8, value: value.to_string() })?);
    }
    Ok(())
}

pub fn set_pair(tag: &mut ID3v2Tag, id: &str, number: Option<i32>, total: Option<i32>) -> Result<(), String> {
    let v = match (number.filter(|v| *v > 0), total.filter(|v| *v > 0)) {
        (Some(n), Some(t)) => format!("{n}/{t}"),
        (Some(n), None) => n.to_string(),
        (None, Some(t)) => format!("0/{t}"),
        (None, None) => String::new(),
    };
    set_text(tag, id, &v)
}

fn set_language(tag: &mut ID3v2Tag, id: &str, value: &str) -> Result<(), String> {
    // 只換沒有描述的那個；保留原本的語言碼。有描述的（iTunNORM 之類）不動。
    let mut lang = *b"eng";
    retain(tag, |f| match f.content() {
        FrameValue::Comment(l) | FrameValue::UnSyncText(l) if f.id_str() == id && l.description.is_empty() => { lang = l.language; false }
        _ => true,
    });
    if !value.trim().is_empty() {
        let lf = LanguageFrame { encoding: TextEncoding::UTF8, language: lang, description: String::new(), content: value.to_string() };
        let v = if id == "COMM" { FrameValue::Comment(lf) } else { FrameValue::UnSyncText(lf) };
        tag.insert(frame(id, v)?);
    }
    Ok(())
}

pub fn set_comment(tag: &mut ID3v2Tag, value: &str) -> Result<(), String> { set_language(tag, "COMM", value) }
pub fn set_lyrics(tag: &mut ID3v2Tag, value: &str) -> Result<(), String> { set_language(tag, "USLT", value) }

/// 移除所有描述相同（大小寫不分）的 TXXX；value 為 None 就只移除。
pub fn set_user_text(tag: &mut ID3v2Tag, description: &str, value: Option<String>) -> Result<(), String> {
    retain(tag, |f| !matches!(f.content(), FrameValue::UserText(t) if f.id_str() == "TXXX" && t.description.eq_ignore_ascii_case(description)));
    if let Some(v) = value {
        tag.insert(frame("TXXX", FrameValue::UserText(EncodedTextFrame { encoding: TextEncoding::UTF8, description: description.into(), content: v }))?);
    }
    Ok(())
}

/// 只換掉自己 email 的 POPM，別的播放器寫的保留。rating 為 None＝移除自己的。
pub fn set_popm(tag: &mut ID3v2Tag, email: &str, rating: Option<u8>) -> Result<(), String> {
    let mut counter = 0u64;
    retain(tag, |f| match f.content() {
        FrameValue::Popularimeter(p) if p.email == email => { counter = p.counter; false }
        _ => true,
    });
    if let Some(r) = rating {
        tag.insert(frame("POPM", FrameValue::Popularimeter(Popularimeter { email: email.into(), rating: r, counter }))?);
    }
    Ok(())
}

pub fn remove_pictures(tag: &mut ID3v2Tag, only: Option<PictureType>) -> usize {
    let before = tag.len();
    retain(tag, |f| match f.content() {
        FrameValue::Picture { picture, .. } => only.is_some_and(|t| picture.pic_type() != t),
        _ => true,
    });
    before - tag.len()
}

pub fn insert_picture(tag: &mut ID3v2Tag, picture: Picture) {
    tag.insert_picture(picture);
}

fn retain(tag: &mut ID3v2Tag, mut keep: impl FnMut(&Frame) -> bool) {
    let flags = tag.flags().clone();
    let mut fresh = ID3v2Tag::default();
    fresh.set_flags(flags);
    // 原本的標籤裡不會有兩個 insert 視為相同的影格，所以照順序 insert 回去不會丟資料。
    for f in std::mem::take(tag).into_iter() {
        if keep(&f) {
            fresh.insert(f);
        }
    }
    *tag = fresh;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_mp3(dir: &std::path::Path) -> String {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats/sample_44100_stereo.mp3");
        let p = dir.join("t.mp3");
        std::fs::copy(src, &p).unwrap();
        p.to_string_lossy().into_owned()
    }

    /// 審查（Code P3-1 #1–#5、P2 #1–#2）找到的情況：在這種「真實世界」的標籤上
    /// 依序寫 ReplayGain、改專輯名、寫評分、換封面，其他欄位都要原樣保留。
    #[test]
    fn edits_keep_every_other_frame_intact() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture_mp3(dir.path());
        modify(&p, |t| {
            set_text(t, "TIT2", "Love/Hate")?;
            set_text(t, "TPE1", "AC/DC")?;
            set_text(t, "TRCK", "3/12")?;
            set_text(t, "TPOS", "1/2")?;
            set_text(t, "TDRC", "2020-05-01")?;
            set_user_text(t, "MusicBrainz Album Id", Some("abc-123".into()))?;
            set_popm(t, "other@player", Some(196))?;
            t.insert(frame("COMM", FrameValue::Comment(LanguageFrame { encoding: TextEncoding::UTF8, language: *b"eng", description: "iTunNORM".into(), content: " 0000 1111".into() }))?);
            set_comment(t, "我的註解 http://x/y")?;
            Ok(())
        }).unwrap();

        // ReplayGain、改一個欄位、評分、封面
        let g = crate::rgcalc::Gain { loudness: -15.0, gain_db: -3.0, peak: 0.9 };
        crate::rgcalc::write_tags(&p, &g, Some(&g)).unwrap();
        let song = crate::models::Song { id: 1, path: p.clone(), ..Default::default() };
        let mut e = crate::tagedit::read(&song);
        assert_eq!(e.title, "Love/Hate", "斜線不能被切開");
        assert_eq!(e.artist, "AC/DC");
        assert_eq!((e.track_number, e.track_total), (Some(3), Some(12)));
        assert_eq!(e.year, Some(2020));
        assert_eq!(e.comment, "我的註解 http://x/y", "有描述的 COMM 不算使用者註解");
        e.album = "新專輯".into();
        crate::tagedit::write(&p, &e).unwrap();
        crate::ratings::write_rating_tag(&p, Some(4)).unwrap();
        crate::tagedit::set_cover(&p, lofty::MimeType::Png, png()).unwrap();
        crate::tagedit::set_cover(&p, lofty::MimeType::Png, png()).unwrap();

        let t = load(&p).unwrap().unwrap();
        assert_eq!(text(&t, "TIT2"), "Love/Hate");
        assert_eq!(text(&t, "TPE1"), "AC/DC");
        assert_eq!(text(&t, "TALB"), "新專輯");
        assert_eq!(text(&t, "TRCK"), "3/12", "沒改的音軌號保留");
        assert_eq!(text(&t, "TPOS"), "1/2");
        assert_eq!(text(&t, "TDRC"), "2020-05-01", "沒改的年份保留原本的寫法");
        assert_eq!(user_text(&t, "MusicBrainz Album Id").as_deref(), Some("abc-123"), "別的 TXXX 保留");
        assert_eq!(user_text(&t, "REPLAYGAIN_TRACK_GAIN").as_deref(), Some("-3.00 dB"));
        assert_eq!(popm(&t, "other@player"), Some(196), "別的播放器的 POPM 保留");
        assert_eq!(crate::ratings::read_rating_tag(&p).unwrap(), Some(4));
        assert!(language_frames(&t, "COMM").any(|l| l.description == "iTunNORM"), "iTunNORM 保留");
        assert_eq!(comment(&t), "我的註解 http://x/y");
        assert_eq!(pictures(&t).len(), 1, "換兩次封面只留一張");
        assert_eq!(t.iter().filter(|f| f.id_str() == "TRCK").count(), 1);

        // 真的改年份才寫；清掉評分只清自己的
        e.year = Some(1999);
        crate::tagedit::write(&p, &e).unwrap();
        crate::ratings::write_rating_tag(&p, None).unwrap();
        let t = load(&p).unwrap().unwrap();
        assert_eq!(text(&t, "TDRC"), "1999");
        assert_eq!(popm(&t, "SonicLedger"), None);
        assert_eq!(popm(&t, "other@player"), Some(196));
        assert_eq!(crate::tagedit::remove_cover(&p).unwrap(), 1);
    }

    fn png() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }
}
