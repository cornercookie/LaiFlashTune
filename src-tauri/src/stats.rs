//! 曲庫統計（P2-7）：只讀，不新增資料表。範圍跟曲庫清單一致：被 CUE 引用的整軌不算一首。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Count {
    pub key: String,
    pub songs: i64,
    pub plays: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MonthPlays {
    /// YYYY-MM（使用者電腦的時區）
    pub month: String,
    pub plays: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryStats {
    pub songs: i64,
    pub missing: i64,
    pub total_ms: i64,
    /// 實體檔案的總大小（位元組）。CUE 分軌共用一個檔，只算一次。
    pub total_bytes: i64,
    pub total_plays: i64,
    pub formats: Vec<Count>,
    pub top_artists: Vec<Count>,
    pub top_albums: Vec<Count>,
    pub monthly: Vec<MonthPlays>,
}

const LIB: &str = "path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)";

fn counts(conn: &rusqlite::Connection, sql: &str, limit: i64) -> rusqlite::Result<Vec<Count>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([limit], |r| Ok(Count { key: r.get(0)?, songs: r.get(1)?, plays: r.get(2)? }))?;
    rows.collect()
}

pub fn library_stats(conn: &rusqlite::Connection, top: i64, months: i64) -> rusqlite::Result<LibraryStats> {
    let (songs, missing, total_ms, total_plays): (i64, i64, i64, i64) = conn.query_row(
        &format!("SELECT COUNT(*), coalesce(SUM(missing = 1), 0), coalesce(SUM(
                      CASE WHEN cue_path IS NOT NULL AND end_ms > start_ms THEN end_ms - start_ms ELSE duration_ms END), 0),
                  coalesce(SUM(play_count), 0) FROM songs WHERE {LIB}"),
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    // 大小：一般歌曲用自己的 file_size；CUE 分軌依 file_path 去重，用整軌那一列的大小。
    let total_bytes: i64 = conn.query_row(
        &format!("SELECT coalesce((SELECT SUM(coalesce(file_size, 0)) FROM songs WHERE {LIB} AND cue_path IS NULL), 0)
                + coalesce((SELECT SUM(coalesce(p.file_size, 0)) FROM songs p
                            WHERE p.path IN (SELECT DISTINCT file_path FROM songs WHERE cue_path IS NOT NULL)), 0)"),
        [], |r| r.get(0),
    )?;
    let formats = counts(conn, &format!(
        "SELECT coalesce(nullif(upper(format), ''), '未知'), COUNT(*), coalesce(SUM(play_count), 0) FROM songs WHERE {LIB}
         GROUP BY 1 ORDER BY 2 DESC, 1 ASC LIMIT ?1"), top.max(1) * 3)?;
    let top_artists = counts(conn, &format!(
        "SELECT artist, COUNT(*), coalesce(SUM(play_count), 0) FROM songs WHERE {LIB} AND coalesce(artist, '') <> ''
         GROUP BY artist HAVING SUM(play_count) > 0 ORDER BY 3 DESC, 1 ASC LIMIT ?1"), top)?;
    let top_albums = counts(conn, &format!(
        "SELECT album || CASE WHEN coalesce(nullif(album_artist, ''), artist, '') <> '' THEN ' — ' || coalesce(nullif(album_artist, ''), artist) ELSE '' END,
                COUNT(*), coalesce(SUM(play_count), 0)
         FROM songs WHERE {LIB} AND coalesce(album, '') <> ''
         GROUP BY album, coalesce(nullif(album_artist, ''), artist) HAVING SUM(play_count) > 0 ORDER BY 3 DESC, 1 ASC LIMIT ?1"), top)?;
    let mut stmt = conn.prepare(
        "SELECT strftime('%Y-%m', played_at, 'localtime') AS m, COUNT(*) FROM play_history
         WHERE played_at IS NOT NULL AND m IS NOT NULL GROUP BY m ORDER BY m DESC LIMIT ?1",
    )?;
    let mut monthly: Vec<MonthPlays> = stmt.query_map([months], |r| Ok(MonthPlays { month: r.get(0)?, plays: r.get(1)? }))?
        .collect::<rusqlite::Result<_>>()?;
    monthly.reverse();
    Ok(LibraryStats { songs, missing, total_ms, total_bytes, total_plays, formats, top_artists, top_albums, monthly })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 完成條件：統計數字跟直接從資料算的一致。這裡不用同一段 SQL，而是把列讀出來在 Rust 裡自己加總比對。
    #[test]
    fn stats_match_independent_computation() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_db(&conn).unwrap();
        let ins = |path: &str, artist: &str, album: &str, format: &str, ms: i64, size: i64, plays: i64, missing: i64| {
            conn.execute(
                "INSERT INTO songs (path, title, artist, album, format, duration_ms, file_size, play_count, missing, file_mtime)
                 VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)",
                rusqlite::params![path, artist, album, format, ms, size, plays, missing],
            ).unwrap();
            conn.last_insert_rowid()
        };
        let a = ins("C:/a.flac", "甲", "一", "flac", 200_000, 30_000_000, 5, 0);
        ins("C:/b.flac", "甲", "一", "FLAC", 100_000, 20_000_000, 3, 0);
        ins("C:/c.mp3", "乙", "二", "mp3", 180_000, 4_000_000, 9, 1);
        ins("C:/d.mp3", "", "", "", 60_000, 1_000_000, 0, 0);
        // CUE：整軌 + 兩首分軌（整軌不算一首，大小只算一次）
        ins("C:/disc.flac", "丙", "三", "flac", 600_000, 90_000_000, 0, 0);
        for (i, (start, end)) in [(0, 250_000), (250_000, 600_000)].iter().enumerate() {
            conn.execute(
                "INSERT INTO songs (path, title, artist, album, format, duration_ms, file_size, play_count, file_mtime, file_path, cue_path, start_ms, end_ms)
                 VALUES (?1, 't', '丙', '三', 'flac', 600000, 90000000, 2, 1, 'C:/disc.flac', 'C:/disc.cue', ?2, ?3)",
                rusqlite::params![format!("C:/disc.flac#{}", i + 1), start, end],
            ).unwrap();
        }
        for at in ["2024-01-15T12:00:00+00:00", "2024-01-20T12:00:00+00:00", "2024-03-02T12:00:00+00:00"] {
            conn.execute("INSERT INTO play_history (song_id, played_at) VALUES (?1, ?2)", rusqlite::params![a, at]).unwrap();
        }

        let s = library_stats(&conn, 10, 24).unwrap();

        // 獨立算一次：把曲庫範圍的列讀出來
        let mut stmt = conn.prepare("SELECT path, artist, album, format, duration_ms, file_size, play_count, missing, file_path, cue_path, start_ms, end_ms FROM songs").unwrap();
        type Row = (String, String, String, String, i64, i64, i64, i64, Option<String>, Option<String>, i64, i64);
        let all: Vec<Row> = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            r.get::<_, Option<String>>(3)?.unwrap_or_default(), r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?))).unwrap()
            .map(|r| r.unwrap()).collect();
        let referenced: std::collections::HashSet<String> = all.iter().filter_map(|r| r.8.clone()).collect();
        let lib: Vec<&Row> = all.iter().filter(|r| !referenced.contains(&r.0)).collect();
        assert_eq!(s.songs, lib.len() as i64);
        assert_eq!(s.songs, 6);
        assert_eq!(s.missing, lib.iter().filter(|r| r.7 == 1).count() as i64);
        let ms: i64 = lib.iter().map(|r| if r.9.is_some() { r.11 - r.10 } else { r.4 }).sum();
        assert_eq!(s.total_ms, ms);
        assert_eq!(s.total_ms, 200_000 + 100_000 + 180_000 + 60_000 + 600_000);
        assert_eq!(s.total_bytes, 30_000_000 + 20_000_000 + 4_000_000 + 1_000_000 + 90_000_000, "CUE 整軌只算一次");
        assert_eq!(s.total_plays, lib.iter().map(|r| r.6).sum::<i64>());
        let flac = s.formats.iter().find(|f| f.key == "FLAC").unwrap();
        assert_eq!(flac.songs, 4, "大小寫視為同一種格式");
        assert!(s.formats.iter().any(|f| f.key == "未知" && f.songs == 1));
        assert_eq!(s.top_artists[0], Count { key: "乙".into(), songs: 1, plays: 9 });
        assert_eq!(s.top_artists[1], Count { key: "甲".into(), songs: 2, plays: 8 });
        assert_eq!(s.top_albums[0].key, "二 — 乙");
        assert_eq!(s.monthly.iter().map(|m| m.plays).sum::<i64>(), 3);
        assert_eq!(s.monthly.len(), 2);
        assert!(s.monthly[0].month < s.monthly[1].month, "舊的在前");
    }
}
