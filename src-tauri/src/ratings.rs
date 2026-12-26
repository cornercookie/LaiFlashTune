//! 評分與自動評分（P2-4）。
//!
//! - `rating`：使用者手動給的 0–5 星，NULL 表示沒評過。手動評分永遠優先。
//! - `auto_rating`：依「聽完」與「略過」次數算出來的 1–5 星，另外存，不會蓋掉手動評分。
//! - 略過：播不到 30% 就手動換歌（前端判斷，因為手動換歌、拖進度條都不經過引擎的曲終）。
//! - 聽完：自然播到下一首，或順序模式播到最後停下來。
//!
//! 自動評分公式（P2 預審 #1 要求寫明）：
//! `balance = (完成 − 略過) ÷ (完成 + 略過 + 2)`，`auto = round(2.5 + 2.5 × balance)` 夾在 1–5；
//! 完成與略過都是 0 時為 NULL。分母的 +2 讓前幾次聽歌不會一下子衝到 5 星或掉到 1 星：
//! 聽完 1 次 → 3 星，聽完 3 次 → 4 星，聽完 8 次以上 → 5 星；略過 1 次 → 2 星，略過 3 次以上 → 1 星。

use lofty::{ItemKey, ItemValue, TagItem, TagType};
use serde::{Deserialize, Serialize};

pub fn compute_auto(complete: i64, skip: i64) -> Option<i32> {
    let (c, s) = (complete.max(0), skip.max(0));
    if c + s == 0 {
        return None;
    }
    let balance = (c - s) as f64 / (c + s + 2) as f64;
    let stars = (2.5 + 2.5 * balance).round() as i32;
    Some(stars.clamp(1, 5))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ListenKind {
    Skip,
    Complete,
}

/// 記一次聽歌結果，同一個交易裡重算自動評分。回傳新的自動評分。
pub fn record_listen(conn: &mut rusqlite::Connection, song_id: i64, kind: ListenKind) -> Result<Option<i32>, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let col = match kind { ListenKind::Skip => "skip_count", ListenKind::Complete => "complete_count" };
    let n = tx.execute(&format!("UPDATE songs SET {col} = coalesce({col}, 0) + 1 WHERE id = ?1"), [song_id])
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("找不到歌曲".into());
    }
    let (c, s): (i64, i64) = tx.query_row(
        "SELECT coalesce(complete_count, 0), coalesce(skip_count, 0) FROM songs WHERE id = ?1", [song_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).map_err(|e| e.to_string())?;
    let auto = compute_auto(c, s);
    tx.execute("UPDATE songs SET auto_rating = ?1 WHERE id = ?2", rusqlite::params![auto, song_id]).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(auto)
}

/// 手動評分；None 清除。只動 `rating`，不碰自動評分。
pub fn set_rating(conn: &rusqlite::Connection, song_id: i64, rating: Option<i32>) -> Result<(), String> {
    if let Some(r) = rating {
        if !(0..=5).contains(&r) {
            return Err("評分要在 0 到 5 星之間".into());
        }
    }
    let n = conn.execute("UPDATE songs SET rating = ?1 WHERE id = ?2", rusqlite::params![rating, song_id]).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("找不到歌曲".into());
    }
    Ok(())
}

/// 星等換成 ID3 POPM 的 0–255（常見播放器的對照：1→1、2→64、3→128、4→196、5→255）。0 星寫 0（未評）。
pub fn popm_value(stars: i32) -> u8 {
    match stars {
        i32::MIN..=0 => 0,
        1 => 1,
        2 => 64,
        3 => 128,
        4 => 196,
        _ => 255,
    }
}

/// POPM 內容：Latin-1 email、0 結尾、評分一個位元組。播放次數欄位可以省略（ID3v2.4 規格 4.17）。
pub const POPM_EMAIL: &str = "SonicLedger";

pub fn popm_bytes(stars: i32) -> Vec<u8> {
    let mut v = POPM_EMAIL.as_bytes().to_vec();
    v.push(0);
    v.push(popm_value(stars));
    v
}

/// 把評分寫進檔案標籤：MP3 等 ID3v2 寫 POPM；FLAC／Ogg 的 Vorbis Comment 寫 `RATING`（0–100）。
/// 其他標籤格式回傳錯誤，由呼叫端逐一列出。None 是清除。
pub fn write_rating_tag(path: &str, rating: Option<i32>) -> Result<(), String> {
    if crate::id3edit::is_id3v2_file(path) {
        // 只換自己（SonicLedger）的 POPM；別的播放器寫的 POPM 與其他影格原樣保留（見 id3edit.rs）
        let value = rating.filter(|r| *r > 0).map(popm_value);
        return crate::id3edit::modify(path, |t| crate::id3edit::set_popm(t, POPM_EMAIL, value));
    }
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("讀取標籤失敗: {e}"))?;
    let tag_type = tagged.primary_tag_type();
    if !matches!(tag_type, TagType::ID3v2 | TagType::VorbisComments) {
        return Err(format!("這個格式（{tag_type:?}）不支援寫入評分"));
    }
    if tagged.primary_tag().is_none() {
        tagged.insert_tag(lofty::Tag::new(tag_type));
    }
    let tag = tagged.primary_tag_mut().ok_or("這個檔案沒有可寫入的標籤")?;
    tag.remove_key(&ItemKey::Popularimeter);
    if let Some(stars) = rating.filter(|r| *r > 0) {
        let item = match tag_type {
            TagType::ID3v2 => TagItem::new(ItemKey::Popularimeter, ItemValue::Binary(popm_bytes(stars))),
            _ => TagItem::new(ItemKey::Popularimeter, ItemValue::Text((stars * 20).to_string())),
        };
        tag.insert_item(item);
    }
    crate::safefs::edit_in_copy(std::path::Path::new(path), |tmp| tagged.save_to_path(tmp).map_err(|e| e.to_string())).map_err(|e| format!("寫入標籤失敗: {e}"))?;
    Ok(())
}

fn stars_from_popm(v: u8) -> i32 {
    match v {
        0 => 0,
        1..=31 => 1,
        32..=95 => 2,
        96..=159 => 3,
        160..=223 => 4,
        _ => 5,
    }
}

/// 讀回檔案裡的評分（測試與診斷用）：回傳星等。
pub fn read_rating_tag(path: &str) -> Result<Option<i32>, String> {
    if crate::id3edit::is_id3v2_file(path) {
        return Ok(crate::id3edit::load(path)?.and_then(|t| crate::id3edit::popm(&t, POPM_EMAIL)).map(stars_from_popm));
    }
    let tagged = lofty::read_from_path(path).map_err(|e| format!("讀取標籤失敗: {e}"))?;
    let Some(tag) = tagged.primary_tag() else { return Ok(None) };
    let Some(item) = tag.get_item_ref(&ItemKey::Popularimeter) else { return Ok(None) };
    Ok(match item.value() {
        ItemValue::Binary(bytes) => {
            let at = bytes.iter().position(|b| *b == 0).map(|i| i + 1);
            at.and_then(|i| bytes.get(i)).map(|v| stars_from_popm(*v))
        }
        ItemValue::Text(t) => t.trim().parse::<i32>().ok().map(|n| ((n + 10) / 20).clamp(0, 5)),
        _ => None,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RatingResult {
    pub updated: i64,
    /// 寫進檔案失敗的：「檔名：原因」，逐一列出。資料庫裡的評分已經改了。
    pub failed: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_rating_rises_with_completes_falls_with_skips() {
        assert_eq!(compute_auto(0, 0), None);
        assert_eq!(compute_auto(1, 0), Some(3));
        assert_eq!(compute_auto(3, 0), Some(4));
        assert_eq!(compute_auto(7, 0), Some(4));
        assert_eq!(compute_auto(8, 0), Some(5));
        assert_eq!(compute_auto(0, 1), Some(2));
        assert_eq!(compute_auto(0, 3), Some(1));
        assert_eq!(compute_auto(5, 5), Some(3));
        // 單調：多聽完一次不會降，多略過一次不會升
        for c in 0..30 {
            for s in 0..30 {
                let base = compute_auto(c, s).unwrap_or(0);
                assert!(compute_auto(c + 1, s).unwrap() >= base);
                if c + s > 0 { assert!(compute_auto(c, s + 1).unwrap() <= base); }
            }
        }
    }

    #[test]
    fn manual_rating_is_never_overwritten_by_listens() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("r.db");
        let id;
        {
            let mut conn = crate::db::open_connection(&db).unwrap();
            crate::db::init_db(&conn).unwrap();
            conn.execute("INSERT INTO songs (path, title, duration_ms, file_mtime) VALUES ('C:/a.flac', 'a', 1000, 1)", []).unwrap();
            id = conn.last_insert_rowid();
            set_rating(&conn, id, Some(2)).unwrap();
            for _ in 0..8 { record_listen(&mut conn, id, ListenKind::Complete).unwrap(); }
            assert!(set_rating(&conn, id, Some(6)).is_err());
            assert!(record_listen(&mut conn, 999, ListenKind::Skip).is_err());
        }
        // 關掉重開：手動評分還在，自動評分另外存
        let mut conn = crate::db::open_connection(&db).unwrap();
        crate::db::init_db(&conn).unwrap();
        let song = crate::db::get_song(&conn, id).unwrap().unwrap();
        assert_eq!((song.rating, song.auto_rating), (Some(2), Some(5)));
        for _ in 0..40 { record_listen(&mut conn, id, ListenKind::Skip).unwrap(); }
        let song = crate::db::get_song(&conn, id).unwrap().unwrap();
        assert_eq!(song.rating, Some(2), "手動評分不被自動值蓋掉");
        assert_eq!(song.skip_count, 40);
        assert_eq!(song.auto_rating, Some(1), "常被略過就下降");
        set_rating(&conn, id, None).unwrap();
        assert_eq!(crate::db::get_song(&conn, id).unwrap().unwrap().rating, None);
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/formats").join(name)
    }

    #[test]
    fn rating_tag_round_trips_for_flac_mp3_and_wav() {
        let dir = tempfile::tempdir().unwrap();
        for (name, kind) in [("sample_44100_stereo.flac", "flac"), ("sample_44100_stereo.mp3", "mp3"), ("sample_44100_stereo.wav", "wav")] {
            let path = dir.path().join(format!("t.{kind}"));
            std::fs::copy(fixture(name), &path).unwrap();
            let p = path.to_string_lossy().to_string();
            write_rating_tag(&p, Some(4)).unwrap();
            assert_eq!(read_rating_tag(&p).unwrap(), Some(4), "{kind}");
            write_rating_tag(&p, Some(1)).unwrap();
            assert_eq!(read_rating_tag(&p).unwrap(), Some(1), "{kind}：改評分不留舊值");
            write_rating_tag(&p, None).unwrap();
            assert_eq!(read_rating_tag(&p).unwrap(), None, "{kind}：清除");
        }
        assert_eq!(popm_bytes(5), b"SonicLedger\0\xff".to_vec());
    }
}
