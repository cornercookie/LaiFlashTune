//! 標籤編輯補齊（P3-1 第 1–3 步）：多的欄位、封面、各標籤格式的讀寫限制。
//!
//! - 讀：直接讀檔案上的主要標籤，不只是資料庫裡掃描時存的欄位。
//! - 寫：只寫主要標籤；檔案原本沒有標籤時，建一個該格式的主要標籤。
//! - 不能寫的情況一律回錯誤並說明原因，不假裝已存：CUE 分軌（多首共用一個實體檔）、WMA（lofty 不支援 ASF）、
//!   超過 50 MB 的檔案加封面（掃描時含封面的大檔會被安全預檢拒絕入庫，見 P0-SE7）。

use std::path::{Path, PathBuf};

use lofty::{ItemKey, MimeType, Picture, PictureType, Tag};

use crate::models::{Song, TagEdit};

/// 一般文字欄位的上限。跟掃描器的單欄上限（4 KB）一致，超過的欄位掃描時會被略過。
pub const FIELD_MAX: usize = 4 * 1024;
/// 內嵌歌詞的上限。掃描器不讀歌詞，所以可以比一般欄位長。
pub const LYRICS_MAX: usize = 64 * 1024;
/// 封面圖檔的上限。
pub const COVER_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 超過這個大小的檔案掃描時走安全預檢，含封面會被拒絕入庫（scanner.rs `LOFTY_MAX_FILE_SIZE`）。
pub const COVER_FILE_LIMIT: u64 = 50 * 1024 * 1024;

/// 這首歌的檔案能不能寫標籤；不能寫時回傳原因（給使用者看）。
pub fn read_only_reason(song: &Song) -> Option<String> {
    if song.cue_path.is_some() || song.file_path.is_some() {
        return Some("CUE 分軌：好幾首共用一個實體檔，標籤要改 .cue 檔，這裡不寫進音檔".into());
    }
    let ext = Path::new(&song.path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "wma" | "asf" | "wmv") {
        return Some("WMA（ASF 容器）：使用的標籤程式庫不支援寫入，先做成唯讀".into());
    }
    None
}

fn tag_type_name(t: lofty::TagType) -> &'static str {
    match t {
        lofty::TagType::APE => "APE",
        lofty::TagType::ID3v1 => "ID3v1",
        lofty::TagType::ID3v2 => "ID3v2",
        lofty::TagType::MP4ilst => "MP4",
        lofty::TagType::VorbisComments => "Vorbis",
        lofty::TagType::RIFFInfo => "RIFF INFO",
        lofty::TagType::AIFFText => "AIFF",
        _ => "其他",
    }
}

fn text(tag: Option<&Tag>, key: &ItemKey) -> String {
    tag.and_then(|t| t.get_string(key)).unwrap_or("").to_string()
}

fn number(tag: Option<&Tag>, key: &ItemKey) -> Option<i32> {
    // 有些格式把「3/12」存在同一欄；只取斜線前面。
    let raw = tag.and_then(|t| t.get_string(key))?;
    raw.split('/').next()?.trim().parse::<i32>().ok().filter(|n| *n > 0)
}

/// 年份欄常存完整日期（「2020-05-01」、「2020-05」）；取開頭的四位數。
fn year(tag: Option<&Tag>) -> Option<i32> {
    // APE 用 Year；Vorbis 有 YEAR 也有 DATE；MP4（©day）、RIFF INFO（ICRD）只有錄音日期。
    let raw = tag.and_then(|t| t.get_string(&ItemKey::Year).or_else(|| t.get_string(&ItemKey::RecordingDate)))?.trim();
    let digits: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 { return None; }
    digits[..4].parse::<i32>().ok().filter(|n| *n > 0)
}

/// 標籤裡現在的值（不含資料庫的後備值），寫入時拿來比對，只改有變的欄位。
fn current_fields(tag: Option<&Tag>) -> TagEdit {
    TagEdit {
        title: text(tag, &ItemKey::TrackTitle),
        artist: text(tag, &ItemKey::TrackArtist),
        album: text(tag, &ItemKey::AlbumTitle),
        genre: text(tag, &ItemKey::Genre),
        album_artist: text(tag, &ItemKey::AlbumArtist),
        composer: text(tag, &ItemKey::Composer),
        comment: text(tag, &ItemKey::Comment),
        lyrics: text(tag, &ItemKey::Lyrics),
        year: year(tag),
        track_number: number(tag, &ItemKey::TrackNumber),
        track_total: number(tag, &ItemKey::TrackTotal),
        disc_number: number(tag, &ItemKey::DiscNumber),
        disc_total: number(tag, &ItemKey::DiscTotal),
        bpm: bpm(tag),
        ..Default::default()
    }
}

/// ID3v2 檔案直接讀影格（見 id3edit.rs 為什麼不用通用 Tag）。
fn id3_fields(t: &lofty::id3::v2::ID3v2Tag) -> TagEdit {
    use crate::id3edit as id3;
    let (track_number, track_total) = id3::pair(t, "TRCK");
    let (disc_number, disc_total) = id3::pair(t, "TPOS");
    TagEdit {
        title: id3::text(t, "TIT2"),
        artist: id3::text(t, "TPE1"),
        album: id3::text(t, "TALB"),
        genre: id3::text(t, "TCON"),
        album_artist: id3::text(t, "TPE2"),
        composer: id3::text(t, "TCOM"),
        comment: id3::comment(t),
        lyrics: id3::lyrics(t),
        year: id3::year(t),
        track_number,
        track_total,
        disc_number,
        disc_total,
        bpm: id3::text(t, "TBPM").trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0).map(|n| n.round() as i32),
        ..Default::default()
    }
}

/// 把讀到的欄位套進 edit（不動 song_id、唯讀原因這些）。
fn apply_fields(edit: &mut TagEdit, f: TagEdit) {
    edit.title = f.title;
    edit.artist = f.artist;
    edit.album = f.album;
    edit.genre = f.genre;
    edit.album_artist = f.album_artist;
    edit.composer = f.composer;
    edit.comment = f.comment;
    edit.lyrics = f.lyrics;
    edit.year = f.year;
    edit.track_number = f.track_number;
    edit.track_total = f.track_total;
    edit.disc_number = f.disc_number;
    edit.disc_total = f.disc_total;
    edit.bpm = f.bpm;
}

fn bpm(tag: Option<&Tag>) -> Option<i32> {
    let raw = tag.and_then(|t| t.get_string(&ItemKey::BPM))?;
    raw.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0).map(|n| n.round() as i32)
}

/// 讀檔案上的標籤。讀不了檔案（或唯讀格式）時，用資料庫裡的欄位，並在 `read_only_reason` 說明。
pub fn read(song: &Song) -> TagEdit {
    let mut edit = TagEdit {
        song_id: song.id,
        title: song.title.clone().unwrap_or_default(),
        artist: song.artist.clone().unwrap_or_default(),
        album: song.album.clone().unwrap_or_default(),
        genre: song.genre.clone().unwrap_or_default(),
        year: song.year,
        track_number: song.track_number.filter(|n| *n > 0),
        disc_number: song.disc_number.filter(|n| *n > 0),
        album_artist: song.album_artist.clone().unwrap_or_default(),
        read_only_reason: read_only_reason(song),
        ..Default::default()
    };
    if edit.read_only_reason.is_some() {
        return edit;
    }
    let tagged = match lofty::read_from_path(&song.path) {
        Ok(t) => t,
        Err(e) => {
            edit.read_only_reason = Some(format!("讀不到檔案的標籤：{e}"));
            return edit;
        }
    };
    edit.tag_format = Some(tag_type_name(tagged.primary_tag_type()).into());
    // 有沒有圖：看所有標籤（圖可能只放在次要標籤）
    edit.has_cover = tagged.tags().iter().any(|t| !t.pictures().is_empty());
    if tagged.primary_tag_type() == lofty::TagType::ID3v2 {
        match crate::id3edit::load(&song.path) {
            Ok(Some(t)) => apply_fields(&mut edit, id3_fields(&t)),
            // 沒有 ID3v2 標籤：欄位維持資料庫的值，寫入時會建一個新標籤
            Ok(None) => {}
            Err(e) => edit.read_only_reason = Some(e),
        }
        return edit;
    }
    // 有主要標籤就以檔案為準（沒有的欄位就是空的）；沒有標籤才用資料庫的值顯示
    if tagged.primary_tag().is_some() {
        apply_fields(&mut edit, current_fields(tagged.primary_tag()));
    }
    edit
}

/// 檢查欄位長度與數字範圍。錯誤訊息給使用者看。
pub fn validate(edit: &TagEdit) -> Result<(), String> {
    for (name, v) in [
        ("歌名", &edit.title), ("歌手", &edit.artist), ("專輯", &edit.album), ("曲風", &edit.genre),
        ("專輯歌手", &edit.album_artist), ("作曲", &edit.composer), ("註解", &edit.comment),
    ] {
        if v.len() > FIELD_MAX {
            return Err(format!("{name}太長（上限 {} KB）", FIELD_MAX / 1024));
        }
    }
    if edit.lyrics.len() > LYRICS_MAX {
        return Err(format!("歌詞太長（上限 {} KB）", LYRICS_MAX / 1024));
    }
    for (name, v, max) in [
        ("年份", edit.year, 9999), ("音軌號", edit.track_number, 9999), ("總音軌數", edit.track_total, 9999),
        ("碟號", edit.disc_number, 999), ("總碟數", edit.disc_total, 999), ("BPM", edit.bpm, 999),
    ] {
        if let Some(n) = v {
            if n < 0 || n > max {
                return Err(format!("{name}要在 0 到 {max} 之間"));
            }
        }
    }
    Ok(())
}

fn set_text(tag: &mut Tag, key: ItemKey, value: &str) {
    let v = value.trim();
    if v.is_empty() {
        tag.remove_key(&key);
    } else {
        tag.insert_text(key, v.to_string());
    }
}

fn set_number(tag: &mut Tag, key: ItemKey, value: Option<i32>) {
    match value.filter(|n| *n > 0) {
        Some(n) => { tag.insert_text(key, n.to_string()); }
        None => tag.remove_key(&key),
    }
}

fn set_pair(tag: &mut Tag, number_key: ItemKey, total_key: ItemKey, number: Option<i32>, total: Option<i32>) {
    tag.remove_key(&total_key);
    let (n, t) = (number.filter(|v| *v > 0), total.filter(|v| *v > 0));
    match (n, t) {
        (Some(n), Some(t)) => { tag.insert_text(number_key, format!("{n}/{t}")); }
        (Some(n), None) => { tag.insert_text(number_key, n.to_string()); }
        // 沒有號碼只有總數：寫成「0/12」是常見寫法，讀回來號碼是空的、總數 12。
        (None, Some(t)) => { tag.insert_text(number_key, format!("0/{t}")); }
        (None, None) => tag.remove_key(&number_key),
    }
}

/// 把編輯內容寫進檔案的主要標籤。空字串＝移除那一欄。歌詞保留換行，不 trim 內文。
pub fn write(path: &str, edit: &TagEdit) -> Result<(), String> {
    validate(edit)?;
    if crate::id3edit::is_id3v2_file(path) {
        return write_id3v2(path, edit);
    }
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("讀取標籤失敗：{e}"))?;
    if tagged.primary_tag().is_none() {
        let kind = tagged.primary_tag_type();
        tagged.insert_tag(Tag::new(kind));
    }
    let old = current_fields(tagged.primary_tag());
    let tag = tagged.primary_tag_mut().ok_or("這個檔案沒有可寫入的標籤")?;
    // 只動有變的欄位：沒改的欄位保留原本的寫法（例如年份「2020-05-01」不會被改成「2020」、多值欄位不會被合併）。
    for (key, new, was) in [
        (ItemKey::TrackTitle, &edit.title, &old.title),
        (ItemKey::TrackArtist, &edit.artist, &old.artist),
        (ItemKey::AlbumTitle, &edit.album, &old.album),
        (ItemKey::Genre, &edit.genre, &old.genre),
        (ItemKey::AlbumArtist, &edit.album_artist, &old.album_artist),
        (ItemKey::Composer, &edit.composer, &old.composer),
        (ItemKey::Comment, &edit.comment, &old.comment),
    ] {
        if new.trim() != was.trim() {
            set_text(tag, key, new);
        }
    }
    if edit.lyrics != old.lyrics {
        if edit.lyrics.trim().is_empty() {
            tag.remove_key(&ItemKey::Lyrics);
        } else {
            tag.insert_text(ItemKey::Lyrics, edit.lyrics.clone());
        }
    }
    if edit.year != old.year {
        // 年份放在哪一欄依格式不同；寫不進去就回錯誤，不讓資料庫跟檔案對不上。
        let keys: &[ItemKey] = match tag.tag_type() {
            lofty::TagType::APE => &[ItemKey::Year],
            // Vorbis 通用的是 DATE；原本有 YEAR 就一起改，免得兩個值不一樣
            lofty::TagType::VorbisComments => if tag.get_string(&ItemKey::Year).is_some() { &[ItemKey::RecordingDate, ItemKey::Year] } else { &[ItemKey::RecordingDate] },
            _ => &[ItemKey::RecordingDate],
        };
        for k in keys {
            tag.remove_key(k);
            if let Some(y) = edit.year.filter(|y| *y > 0) {
                if !tag.insert_text(k.clone(), y.to_string()) {
                    return Err("這個格式的標籤沒有年份欄，寫不進去".into());
                }
            }
        }
    }
    // ID3v2（TRCK／TPOS）與 APE（Track／Disc）把「第幾首／共幾首」存在同一欄，寫成「3/12」；
    // lofty 0.9 轉換時不會自己合併，分開寫會讓總數蓋掉號碼。其他格式（Vorbis、MP4、RIFF INFO）分開存。
    let track_changed = (edit.track_number, edit.track_total) != (old.track_number, old.track_total);
    let disc_changed = (edit.disc_number, edit.disc_total) != (old.disc_number, old.disc_total);
    if matches!(tag.tag_type(), lofty::TagType::ID3v2 | lofty::TagType::APE) {
        if track_changed { set_pair(tag, ItemKey::TrackNumber, ItemKey::TrackTotal, edit.track_number, edit.track_total); }
        if disc_changed { set_pair(tag, ItemKey::DiscNumber, ItemKey::DiscTotal, edit.disc_number, edit.disc_total); }
    } else {
        if track_changed {
            set_number(tag, ItemKey::TrackNumber, edit.track_number);
            set_number(tag, ItemKey::TrackTotal, edit.track_total);
        }
        if disc_changed {
            set_number(tag, ItemKey::DiscNumber, edit.disc_number);
            set_number(tag, ItemKey::DiscTotal, edit.disc_total);
        }
    }
    if edit.bpm != old.bpm {
        set_number(tag, ItemKey::BPM, edit.bpm);
    }
    crate::safefs::edit_in_copy(std::path::Path::new(path), |tmp| tagged.save_to_path(tmp).map_err(|e| e.to_string())).map_err(|e| format!("寫入標籤失敗：{e}"))
}

/// ID3v2：只換有變的影格，其他影格（TXXX、別家的 POPM、iTunNORM、圖片…）原樣保留。
fn write_id3v2(path: &str, edit: &TagEdit) -> Result<(), String> {
    use crate::id3edit as id3;
    crate::id3edit::modify(path, |t| {
        let old = id3_fields(t);
        for (id, new, was) in [
            ("TIT2", &edit.title, &old.title),
            ("TPE1", &edit.artist, &old.artist),
            ("TALB", &edit.album, &old.album),
            ("TCON", &edit.genre, &old.genre),
            ("TPE2", &edit.album_artist, &old.album_artist),
            ("TCOM", &edit.composer, &old.composer),
        ] {
            if new.trim() != was.trim() {
                id3::set_text(t, id, new)?;
            }
        }
        if edit.comment.trim() != old.comment.trim() { id3::set_comment(t, &edit.comment)?; }
        if edit.lyrics != old.lyrics { id3::set_lyrics(t, &edit.lyrics)?; }
        if edit.year != old.year {
            id3::set_text(t, "TDRC", &edit.year.filter(|y| *y > 0).map(|y| y.to_string()).unwrap_or_default())?;
        }
        if (edit.track_number, edit.track_total) != (old.track_number, old.track_total) {
            id3::set_pair(t, "TRCK", edit.track_number, edit.track_total)?;
        }
        if (edit.disc_number, edit.disc_total) != (old.disc_number, old.disc_total) {
            id3::set_pair(t, "TPOS", edit.disc_number, edit.disc_total)?;
        }
        if edit.bpm != old.bpm {
            id3::set_text(t, "TBPM", &edit.bpm.filter(|b| *b > 0).map(|b| b.to_string()).unwrap_or_default())?;
        }
        Ok(())
    })
}

/// 讀圖檔，確認是 JPEG 或 PNG 而且解得開。回傳 (MIME, 原始位元組)。其他格式先轉成 JPEG。
pub fn load_cover_image(image_path: &Path) -> Result<(MimeType, Vec<u8>), String> {
    let meta = std::fs::metadata(image_path).map_err(|e| format!("讀不到圖檔：{e}"))?;
    if !meta.is_file() {
        return Err("選的不是檔案".into());
    }
    if meta.len() > COVER_MAX_BYTES {
        return Err(format!("圖檔太大（上限 {} MB）", COVER_MAX_BYTES / 1024 / 1024));
    }
    let bytes = std::fs::read(image_path).map_err(|e| format!("讀不到圖檔：{e}"))?;
    let format = image::guess_format(&bytes).map_err(|_| "看不出這是什麼圖檔".to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("圖檔解不開：{e}"))?;
    match format {
        image::ImageFormat::Jpeg => Ok((MimeType::Jpeg, bytes)),
        image::ImageFormat::Png => Ok((MimeType::Png, bytes)),
        _ => {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img.to_rgb8())
                .write_to(&mut out, image::ImageFormat::Jpeg)
                .map_err(|e| format!("轉成 JPEG 失敗：{e}"))?;
            Ok((MimeType::Jpeg, out.into_inner()))
        }
    }
}

/// 換掉（或加上）正面封面。其他種類的圖片保留。
pub fn set_cover(path: &str, mime: MimeType, data: Vec<u8>) -> Result<(), String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > COVER_FILE_LIMIT {
        return Err("這個檔案超過 50 MB；掃描時含嵌入封面的大檔會被安全檢查拒絕入庫，所以不寫進去。可以改在同一個資料夾放 cover.jpg".into());
    }
    if crate::id3edit::is_id3v2_file(path) {
        return crate::id3edit::modify(path, |t| {
            crate::id3edit::remove_pictures(t, Some(PictureType::CoverFront));
            crate::id3edit::insert_picture(t, Picture::new_unchecked(PictureType::CoverFront, mime, None, data));
            Ok(())
        }).map_err(|e| format!("寫入封面失敗：{e}"));
    }
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("讀取標籤失敗：{e}"))?;
    if tagged.primary_tag().is_none() {
        let kind = tagged.primary_tag_type();
        tagged.insert_tag(Tag::new(kind));
    }
    let tag = tagged.primary_tag_mut().ok_or("這個檔案沒有可寫入的標籤")?;
    if tag.tag_type() == lofty::TagType::MP4ilst {
        // MP4 的圖沒有種類（讀出來都是「其他」），只刪正面封面會留下舊圖；換封面就全部換掉。
        let kinds: Vec<PictureType> = tag.pictures().iter().map(|p| p.pic_type()).collect();
        for k in kinds { tag.remove_picture_type(k); }
    } else {
        tag.remove_picture_type(PictureType::CoverFront);
    }
    tag.push_picture(Picture::new_unchecked(PictureType::CoverFront, mime, None, data));
    crate::safefs::edit_in_copy(std::path::Path::new(path), |tmp| tagged.save_to_path(tmp).map_err(|e| e.to_string())).map_err(|e| format!("寫入封面失敗：{e}"))
}

/// 移除所有嵌入圖片。回傳移除了幾張。
pub fn remove_cover(path: &str) -> Result<usize, String> {
    if crate::id3edit::is_id3v2_file(path) {
        let mut removed = 0;
        let has = crate::id3edit::load(path)?.is_some_and(|t| !crate::id3edit::pictures(&t).is_empty());
        if has {
            crate::id3edit::modify(path, |t| { removed = crate::id3edit::remove_pictures(t, None); Ok(()) })?;
        }
        return Ok(removed);
    }
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("讀取標籤失敗：{e}"))?;
    let mut removed = 0;
    let types: Vec<lofty::TagType> = tagged.tags().iter().map(|t| t.tag_type()).collect();
    for tt in types {
        let Some(tag) = tagged.tag_mut(tt) else { continue };
        removed += tag.pictures().len();
        let kinds: Vec<PictureType> = tag.pictures().iter().map(|p| p.pic_type()).collect();
        for k in kinds {
            tag.remove_picture_type(k);
        }
    }
    if removed > 0 {
        crate::safefs::edit_in_copy(std::path::Path::new(path), |tmp| tagged.save_to_path(tmp).map_err(|e| e.to_string())).map_err(|e| format!("寫入失敗：{e}"))?;
    }
    Ok(removed)
}

/// 取出嵌入封面（正面優先，沒有就第一張）。回傳 (副檔名, 位元組)。
pub fn embedded_cover(path: &str) -> Result<Option<(&'static str, Vec<u8>)>, String> {
    let tagged = lofty::read_from_path(path).map_err(|e| format!("讀取標籤失敗：{e}"))?;
    let mut pics: Vec<&Picture> = tagged.tags().iter().flat_map(|t| t.pictures().iter()).collect();
    pics.sort_by_key(|p| if p.pic_type() == PictureType::CoverFront { 0 } else { 1 });
    let Some(p) = pics.first() else { return Ok(None) };
    let ext = match p.mime_type() {
        MimeType::Png => "png",
        MimeType::Jpeg => "jpg",
        MimeType::Gif => "gif",
        MimeType::Bmp => "bmp",
        MimeType::Tiff => "tiff",
        _ => "bin",
    };
    Ok(Some((ext, p.data().to_vec())))
}

/// 匯出封面到指定的路徑；路徑已經有檔案就不覆蓋。
/// 副檔名一律依圖片內容決定，只會是 .jpg 或 .png（不照呼叫端給的副檔名，不然可以寫出 .bat、.lnk 之類的檔案）；
/// 其他格式先轉成 JPEG。用「只建新檔」的方式寫，不跟隨已存在的檔案或連結。
pub fn export_cover(path: &str, out: &Path) -> Result<PathBuf, String> {
    let (ext, data) = embedded_cover(path)?.ok_or("這首歌沒有嵌入封面")?;
    let (ext, data) = match ext {
        "jpg" | "png" => (ext, data),
        _ => {
            let img = image::load_from_memory(&data).map_err(|_| "嵌入的圖解不開，沒辦法匯出".to_string())?;
            let mut buf = std::io::Cursor::new(Vec::new());
            img.to_rgb8().write_to(&mut buf, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
            ("jpg", buf.into_inner())
        }
    };
    let out = out.with_extension(ext);
    crate::safefs::write_new(&out, &data).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("{} 已經有檔案，不覆蓋", out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        } else {
            format!("寫不進去：{e}")
        }
    })?;
    Ok(out)
}

/// 用圖片位元組在 `dir` 產生縮圖（跟掃描用同一個大小與檔名規則），回傳路徑。
pub fn thumbnail_into(dir: &Path, image: &[u8], source_path: &str) -> Option<String> {
    crate::scanner::cover_thumbnail_into(dir, image, Path::new(source_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav_with_tag(dir: &Path, name: &str) -> String {
        let path = dir.join(name);
        let (rate, n) = (8000u32, 800u32);
        let data_len = n * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat(0u8).take(data_len as usize));
        std::fs::write(&path, b).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("formats").join(name)
    }

    fn song(path: &str) -> Song {
        Song { id: 1, path: path.into(), ..Default::default() }
    }

    fn full_edit() -> TagEdit {
        TagEdit {
            song_id: 1,
            title: "標題".into(),
            artist: "歌手".into(),
            album: "專輯".into(),
            genre: "流行".into(),
            year: Some(2024),
            track_number: Some(3),
            disc_number: Some(1),
            album_artist: "合輯歌手".into(),
            composer: "作曲者".into(),
            comment: "註解".into(),
            track_total: Some(12),
            disc_total: Some(2),
            lyrics: "第一行\n第二行".into(),
            bpm: Some(128),
            ..Default::default()
        }
    }

    #[test]
    fn extended_fields_round_trip_on_mp3_flac_and_wav() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = vec![wav_with_tag(dir.path(), "a.wav")];
        for f in ["sample_44100_stereo.mp3", "sample_44100_stereo.flac"] {
            let src = fixture(f);
            assert!(src.exists(), "測試檔不見了：{f}");
            let dst = dir.path().join(f);
            std::fs::copy(&src, &dst).unwrap();
            paths.push(dst.to_string_lossy().into_owned());
        }
        assert_eq!(paths.len(), 3);
        for p in &paths {
            write(p, &full_edit()).unwrap_or_else(|e| panic!("{p}: {e}"));
            let got = read(&song(p));
            assert!(got.read_only_reason.is_none(), "{p}: {:?}", got.read_only_reason);
            let want = full_edit();
            assert_eq!(got.title, want.title, "{p}");
            assert_eq!(got.album_artist, want.album_artist, "{p}");
            assert_eq!(got.composer, want.composer, "{p}");
            assert_eq!(got.comment, want.comment, "{p}");
            assert_eq!(got.track_number, want.track_number, "{p}");
            assert_eq!(got.track_total, want.track_total, "{p}");
            assert_eq!(got.disc_number, want.disc_number, "{p}");
            assert_eq!(got.disc_total, want.disc_total, "{p}");
            assert_eq!(got.bpm, want.bpm, "{p}");
            assert_eq!(got.lyrics.replace("\r\n", "\n"), want.lyrics, "{p}");
            // 清空一欄就移除
            let mut cleared = full_edit();
            cleared.composer.clear();
            cleared.bpm = None;
            write(p, &cleared).unwrap();
            let got = read(&song(p));
            assert_eq!(got.composer, "", "{p}");
            assert_eq!(got.bpm, None, "{p}");
            assert_eq!(got.album_artist, "合輯歌手", "{p}：沒動的欄位要留著");
        }
    }

    #[test]
    fn untouched_fields_keep_their_original_form() {
        // 年份存成完整日期時，只改歌名不會把日期改成「2020」
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.flac");
        std::fs::copy(fixture("sample_44100_stereo.flac"), &p).unwrap();
        let p = p.to_string_lossy().into_owned();
        {
            let mut t = lofty::read_from_path(&p).unwrap();
            if t.primary_tag().is_none() { let k = t.primary_tag_type(); t.insert_tag(Tag::new(k)); }
            let tag = t.primary_tag_mut().unwrap();
            tag.insert_text(ItemKey::Year, "2020-05-01".into());
            tag.insert_text(ItemKey::TrackTitle, "舊".into());
            t.save_to_path(&p).unwrap();
        }
        let mut e = read(&song(&p));
        assert_eq!(e.year, Some(2020), "讀得出完整日期的年份");
        e.title = "新".into();
        write(&p, &e).unwrap();
        let t = lofty::read_from_path(&p).unwrap();
        let tag = t.primary_tag().unwrap();
        assert_eq!(tag.get_string(&ItemKey::TrackTitle), Some("新"));
        assert_eq!(tag.get_string(&ItemKey::Year), Some("2020-05-01"), "沒動的年份保留原本的寫法");
        // 真的改了年份才會重寫
        e.year = Some(1999);
        write(&p, &e).unwrap();
        assert_eq!(lofty::read_from_path(&p).unwrap().primary_tag().unwrap().get_string(&ItemKey::Year), Some("1999"));
    }

    #[test]
    fn write_creates_primary_tag_when_file_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let p = wav_with_tag(dir.path(), "bare.wav");
        assert!(lofty::read_from_path(&p).unwrap().primary_tag().is_none());
        write(&p, &full_edit()).unwrap();
        assert_eq!(read(&song(&p)).title, "標題");
    }

    #[test]
    fn read_only_for_cue_tracks_and_wma_and_limits_are_checked() {
        let mut s = song(r"C:\m\disc.flac#2");
        s.cue_path = Some(r"C:\m\disc.cue".into());
        assert!(read(&s).read_only_reason.unwrap().contains("CUE"));
        assert!(read(&song(r"C:\m\a.wma")).read_only_reason.unwrap().contains("WMA"));
        let mut e = full_edit();
        e.lyrics = "字".repeat(LYRICS_MAX);
        assert!(validate(&e).is_err());
        let mut e = full_edit();
        e.bpm = Some(5000);
        assert!(validate(&e).is_err());
    }

    #[test]
    fn cover_set_export_remove_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let src = fixture("sample_44100_stereo.mp3");
        let p = dir.path().join("c.mp3");
        std::fs::copy(&src, &p).unwrap();
        let p = p.to_string_lossy().into_owned();
        // 做一張 8x8 的 PNG
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 10, 10]));
        let png = dir.path().join("cover.png");
        img.save(&png).unwrap();
        let (mime, data) = load_cover_image(&png).unwrap();
        assert_eq!(mime, MimeType::Png);
        set_cover(&p, mime, data.clone()).unwrap();
        assert!(read(&song(&p)).has_cover);
        // 再換一次，正面封面只會有一張
        set_cover(&p, MimeType::Png, data.clone()).unwrap();
        let tagged = lofty::read_from_path(&p).unwrap();
        let fronts = tagged.primary_tag().unwrap().pictures().iter().filter(|x| x.pic_type() == PictureType::CoverFront).count();
        assert_eq!(fronts, 1);
        let out = export_cover(&p, &dir.path().join("out")).unwrap();
        assert_eq!(out.extension().unwrap(), "png");
        assert_eq!(std::fs::read(&out).unwrap(), data);
        assert!(export_cover(&p, &out).is_err(), "已有檔案不覆蓋");
        let evil = export_cover(&p, &dir.path().join("x.bat")).unwrap();
        assert_eq!(evil.extension().unwrap(), "png", "副檔名依圖片內容，不照呼叫端給的");
        let thumb_dir = dir.path().join("covers");
        std::fs::create_dir_all(&thumb_dir).unwrap();
        let thumb = thumbnail_into(&thumb_dir, &data, &p).expect("縮圖");
        assert!(Path::new(&thumb).is_file());
        assert_eq!(remove_cover(&p).unwrap(), 1);
        assert!(!read(&song(&p)).has_cover);
        // 不是圖的檔案要拒絕
        let junk = dir.path().join("x.png");
        std::fs::write(&junk, b"not an image").unwrap();
        assert!(load_cover_image(&junk).is_err());
    }
}
