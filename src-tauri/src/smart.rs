//! 智慧歌單規則（P2-5）：多條規則、全部符合／任一符合、依欄位型別給運算子、上限與排序、以資料夾為來源。
//!
//! 規則存在 `playlists.smart_json`。欄位、運算子、排序欄都只能從白名單選，值一律用參數綁定，
//! 不接受自由 SQL。舊版只有 `smart_playlist_rules`（全部 AND）的歌單，讀取時換算成同樣的結構。

use serde::{Deserialize, Serialize};

use crate::db::{list_smart_playlist_rules, song_from_row_pub};
use crate::models::Song;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Text,
    Number,
    Date,
}

/// 欄位白名單：(欄名, 型別)。欄名直接是 songs 的欄位。
pub const FIELDS: &[(&str, FieldType)] = &[
    ("title", FieldType::Text),
    ("artist", FieldType::Text),
    ("album", FieldType::Text),
    ("album_artist", FieldType::Text),
    ("genre", FieldType::Text),
    ("format", FieldType::Text),
    ("path", FieldType::Text),
    ("play_count", FieldType::Number),
    ("year", FieldType::Number),
    ("duration_ms", FieldType::Number),
    ("bitrate", FieldType::Number),
    ("sample_rate", FieldType::Number),
    ("channels", FieldType::Number),
    ("track_number", FieldType::Number),
    ("rating", FieldType::Number),
    ("auto_rating", FieldType::Number),
    ("skip_count", FieldType::Number),
    ("added_at", FieldType::Date),
    ("last_played_at", FieldType::Date),
];

pub const MAX_RULES: usize = 50;
pub const MAX_FOLDERS: usize = 50;
pub const MAX_LIMIT: i64 = 100_000;
const MAX_VALUE_LEN: usize = 1024;

pub fn field_type(field: &str) -> Option<FieldType> {
    FIELDS.iter().find(|(name, _)| *name == field).map(|(_, t)| *t)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SmartRule {
    pub field: String,
    /// 文字：contains／eq／neq；數字與日期：gt／lt／between。
    pub op: String,
    pub value: String,
    #[serde(default)]
    pub value2: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SmartSort {
    pub field: String,
    /// "asc" 或 "desc"
    pub dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SmartSpec {
    /// "all"（全部符合）或 "any"（任一符合）
    #[serde(default = "default_match")]
    pub match_mode: String,
    #[serde(default)]
    pub rules: Vec<SmartRule>,
    /// 只收這些資料夾底下的歌（路徑前綴）；空的就是整個曲庫。
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub sort: Option<SmartSort>,
    /// 最多幾首；None = 不限。
    #[serde(default)]
    pub limit: Option<i64>,
}

fn default_match() -> String {
    "all".into()
}

impl Default for SmartSpec {
    fn default() -> Self {
        SmartSpec { match_mode: default_match(), rules: Vec::new(), folders: Vec::new(), sort: None, limit: None }
    }
}

/// 檢查並正規化。錯誤訊息是給使用者看的。
pub fn validate(spec: &SmartSpec) -> Result<SmartSpec, String> {
    let match_mode = match spec.match_mode.as_str() {
        "all" | "any" => spec.match_mode.clone(),
        _ => return Err("比對方式只能是「全部符合」或「任一符合」".into()),
    };
    if spec.rules.len() > MAX_RULES {
        return Err(format!("規則最多 {MAX_RULES} 條"));
    }
    if spec.folders.len() > MAX_FOLDERS {
        return Err(format!("資料夾最多 {MAX_FOLDERS} 個"));
    }
    let mut rules = Vec::with_capacity(spec.rules.len());
    for rule in &spec.rules {
        let ty = field_type(&rule.field).ok_or_else(|| format!("不能用這個欄位當條件：{}", rule.field))?;
        let ok_op = match ty {
            FieldType::Text => matches!(rule.op.as_str(), "contains" | "eq" | "neq"),
            FieldType::Number | FieldType::Date => matches!(rule.op.as_str(), "gt" | "lt" | "between"),
        };
        if !ok_op {
            return Err(format!("「{}」不能用運算子 {}", rule.field, rule.op));
        }
        let value = rule.value.trim().to_string();
        let value2 = rule.value2.as_ref().map(|v| v.trim().to_string());
        if value.len() > MAX_VALUE_LEN || value2.as_ref().map(|v| v.len() > MAX_VALUE_LEN).unwrap_or(false) {
            return Err("條件的值太長".into());
        }
        if rule.op == "between" && value2.as_deref().unwrap_or("").is_empty() {
            return Err(format!("「{}」介於要填兩個值", rule.field));
        }
        match ty {
            FieldType::Number => {
                for v in std::iter::once(&value).chain(value2.iter().filter(|_| rule.op == "between")) {
                    v.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| format!("「{}」要填數字：{v}", rule.field))?;
                }
            }
            FieldType::Date => {
                for v in std::iter::once(&value).chain(value2.iter().filter(|_| rule.op == "between")) {
                    if !is_date(v) {
                        return Err(format!("「{}」要填日期（YYYY-MM-DD）：{v}", rule.field));
                    }
                }
            }
            FieldType::Text => {
                if value.is_empty() && rule.op == "contains" {
                    return Err(format!("「{}」包含要填文字", rule.field));
                }
            }
        }
        rules.push(SmartRule {
            field: rule.field.clone(),
            op: rule.op.clone(),
            value,
            value2: if rule.op == "between" { value2 } else { None },
        });
    }
    let mut folders = Vec::new();
    for folder in &spec.folders {
        let f = folder.trim().trim_end_matches(['\\', '/']).to_string();
        if f.is_empty() || f.len() > MAX_VALUE_LEN {
            return Err("資料夾路徑不正確".into());
        }
        if !folders.contains(&f) {
            folders.push(f);
        }
    }
    let sort = match &spec.sort {
        None => None,
        Some(s) => {
            if s.field != "random" && field_type(&s.field).is_none() {
                return Err(format!("不能依這個欄位排序：{}", s.field));
            }
            let dir = if s.dir.eq_ignore_ascii_case("desc") { "desc" } else { "asc" };
            Some(SmartSort { field: s.field.clone(), dir: dir.into() })
        }
    };
    let limit = match spec.limit {
        None => None,
        Some(n) if (1..=MAX_LIMIT).contains(&n) => Some(n),
        Some(_) => return Err(format!("上限要在 1 到 {MAX_LIMIT} 首之間")),
    };
    Ok(SmartSpec { match_mode, rules, folders, sort, limit })
}

/// YYYY-MM-DD，月日在合理範圍。
fn is_date(v: &str) -> bool {
    chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").is_ok()
}

fn like_escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// 把規格組成 WHERE 子句與參數。欄名只來自白名單，值全部綁定。
fn build_where(spec: &SmartSpec) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let mut params: Vec<Value> = Vec::new();
    let mut push = |params: &mut Vec<Value>, v: Value| -> String {
        params.push(v);
        format!("?{}", params.len())
    };
    let mut clauses: Vec<String> = Vec::new();
    for rule in &spec.rules {
        let Some(ty) = field_type(&rule.field) else { continue };
        let col = FIELDS.iter().find(|(n, _)| *n == rule.field).map(|(n, _)| *n).unwrap_or("title");
        let frag = match (ty, rule.op.as_str()) {
            (FieldType::Text, "contains") => {
                let p = push(&mut params, Value::Text(format!("%{}%", like_escape(&rule.value))));
                format!("coalesce({col}, '') LIKE {p} ESCAPE '\\'")
            }
            (FieldType::Text, "eq") => {
                let p = push(&mut params, Value::Text(rule.value.clone()));
                format!("coalesce({col}, '') = {p} COLLATE NOCASE")
            }
            (FieldType::Text, "neq") => {
                let p = push(&mut params, Value::Text(rule.value.clone()));
                format!("coalesce({col}, '') <> {p} COLLATE NOCASE")
            }
            (FieldType::Number, op) => {
                let a = rule.value.parse::<f64>().unwrap_or(0.0);
                match op {
                    "gt" => { let p = push(&mut params, Value::Real(a)); format!("{col} > {p}") }
                    "lt" => { let p = push(&mut params, Value::Real(a)); format!("{col} < {p}") }
                    _ => {
                        let b = rule.value2.as_deref().and_then(|v| v.parse::<f64>().ok()).unwrap_or(a);
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        let p1 = push(&mut params, Value::Real(lo));
                        let p2 = push(&mut params, Value::Real(hi));
                        format!("{col} BETWEEN {p1} AND {p2}")
                    }
                }
            }
            (FieldType::Date, op) => {
                // 欄位是 RFC 3339 文字；用 date(…, 'localtime') 取本機日期比較（跟曲庫統計一致；不然台北 0–8 點加入的歌會差一天）。大於＝那天之後，小於＝那天之前，介於含頭尾兩天。
                match op {
                    "gt" => { let p = push(&mut params, Value::Text(rule.value.clone())); format!("date({col}, 'localtime') > {p}") }
                    "lt" => { let p = push(&mut params, Value::Text(rule.value.clone())); format!("date({col}, 'localtime') < {p}") }
                    _ => {
                        let a = rule.value.clone();
                        let b = rule.value2.clone().unwrap_or_else(|| a.clone());
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        let p1 = push(&mut params, Value::Text(lo));
                        let p2 = push(&mut params, Value::Text(hi));
                        format!("date({col}, 'localtime') BETWEEN {p1} AND {p2}")
                    }
                }
            }
            _ => continue,
        };
        clauses.push(frag);
    }
    let joiner = if spec.match_mode == "any" { " OR " } else { " AND " };
    let mut where_parts: Vec<String> = vec![
        // 被 CUE 引用的整軌不算曲庫裡的一首（跟清單、搜尋一致）。
        "path NOT IN (SELECT DISTINCT file_path FROM songs WHERE file_path IS NOT NULL)".into(),
    ];
    if !clauses.is_empty() {
        where_parts.push(format!("({})", clauses.join(joiner)));
    }
    if !spec.folders.is_empty() {
        let mut ors = Vec::new();
        for folder in &spec.folders {
            // 資料夾本身或它底下：前綴加分隔符，避免 C:\Music 吃到 C:\Music2。
            let p1 = push(&mut params, Value::Text(format!("{}\\\\%", like_escape(folder))));
            let p2 = push(&mut params, Value::Text(format!("{}/%", like_escape(folder))));
            ors.push(format!("path LIKE {p1} ESCAPE '\\' OR path LIKE {p2} ESCAPE '\\'"));
        }
        where_parts.push(format!("({})", ors.join(" OR ")));
    }
    (where_parts.join(" AND "), params)
}

fn order_sql(spec: &SmartSpec) -> String {
    match &spec.sort {
        Some(s) if s.field == "random" => "random()".into(),
        Some(s) => {
            let col = FIELDS.iter().find(|(n, _)| *n == s.field).map(|(n, _)| *n).unwrap_or("title");
            let dir = if s.dir == "desc" { "DESC" } else { "ASC" };
            // 空值排在最後；同值依曲名、id 排，讓結果每次一樣。
            format!("({col} IS NULL) ASC, {col} {dir}, title ASC, id ASC")
        }
        None => "added_at DESC, title ASC, id ASC".into(),
    }
}

pub(crate) const SONG_COLUMNS: &str = "id, path, title, artist, album, album_artist, genre, year, duration_ms,
         file_mtime, file_size, cover_path, title_pinyin, artist_pinyin,
         title_pinyin_initial, artist_pinyin_initial, added_at, play_count, last_played_at,
         track_number, disc_number, format, bitrate, sample_rate, channels, missing,
         replaygain_track_gain, replaygain_track_peak, replaygain_album_gain, replaygain_album_peak,
         file_path, cue_path, start_ms, end_ms, rating, auto_rating, skip_count";

/// 依規格查歌。limit／offset 是分頁；規格的上限另外套用在分頁之前。
pub fn query(conn: &rusqlite::Connection, spec: &SmartSpec, page_limit: i64, offset: i64) -> rusqlite::Result<Vec<Song>> {
    use rusqlite::types::Value;
    let (where_sql, mut params) = build_where(spec);
    let order = order_sql(spec);
    let cap = spec.limit.unwrap_or(i64::MAX);
    // 規格上限 50、第二頁 offset 500 時應該是空的：先在子查詢取前 cap 首，再分頁。
    // SQLite 不保證子查詢的順序會留到外層，所以先算列號，內外層都依列號排。
    params.push(Value::Integer(cap));
    let cap_idx = params.len();
    params.push(Value::Integer(page_limit.max(0)));
    let lim_idx = params.len();
    params.push(Value::Integer(offset.max(0)));
    let off_idx = params.len();
    let sql = format!(
        "SELECT {SONG_COLUMNS} FROM (
           SELECT *, ROW_NUMBER() OVER (ORDER BY {order}) AS smart_rn FROM songs WHERE {where_sql}
           ORDER BY smart_rn LIMIT ?{cap_idx}
         ) AS picked
         ORDER BY smart_rn LIMIT ?{lim_idx} OFFSET ?{off_idx}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), song_from_row_pub)?;
    rows.collect()
}

/// 舊版規則（smart_playlist_rules，全部 AND，運算子 > < = like !=）換算成新規格。
/// 換算不了的規則照舊版的作法略過；排序沿用舊版：有播放次數規則就依播放次數由多到少，否則依加入時間由新到舊。
pub fn from_legacy(conn: &rusqlite::Connection, playlist_id: i64) -> rusqlite::Result<SmartSpec> {
    let legacy = list_smart_playlist_rules(conn, playlist_id)?;
    let mut rules = Vec::new();
    for r in &legacy {
        let Some(ty) = field_type(&r.field) else { continue };
        let op = match (ty, r.operator.as_str()) {
            (FieldType::Text, "like") => "contains",
            (FieldType::Text, "=") => "eq",
            (FieldType::Text, "!=") => "neq",
            (_, ">") if ty != FieldType::Text => "gt",
            (_, "<") if ty != FieldType::Text => "lt",
            // 數字的「等於」換成「介於 v 到 v」（舊版支援 play_count = 0 這類規則）
            (FieldType::Number, "=") => "between",
            // 數字的「不等於」新規格沒有對應；略過會變成「全部歌曲」，所以不換算，回錯誤讓使用者重設
            (FieldType::Number, "!=") => return Err(bad_spec("這個智慧歌單的舊規則有「數字不等於」，新的規則編輯器沒有這個條件，請重新設定規則")),
            _ => continue,
        };
        let mut value = r.value.clone();
        if ty == FieldType::Date {
            // 舊版存完整的 RFC 3339 或空字串；空字串代表「全部」，取日期部分。
            if value.is_empty() { continue; }
            value = value.chars().take(10).collect();
            if !is_date(&value) { continue; }
        }
        let value2 = (op == "between").then(|| value.clone());
        rules.push(SmartRule { field: r.field.clone(), op: op.into(), value, value2 });
    }
    let by_plays = legacy.iter().any(|r| r.field == "play_count");
    Ok(SmartSpec {
        match_mode: "all".into(),
        rules,
        folders: Vec::new(),
        sort: Some(if by_plays {
            SmartSort { field: "play_count".into(), dir: "desc".into() }
        } else {
            SmartSort { field: "added_at".into(), dir: "desc".into() }
        }),
        limit: None,
    })
}

pub fn load_spec(conn: &rusqlite::Connection, playlist_id: i64) -> rusqlite::Result<Option<SmartSpec>> {
    let raw: Option<String> = match conn.query_row("SELECT smart_json FROM playlists WHERE id = ?1", [playlist_id], |r| r.get(0)) {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some(json) = raw else { return Ok(None) };
    // 有存規格卻讀不了（壞掉，或之後白名單變嚴）：不能退回舊版規則，舊版規則存新版時已經刪了，
    // 退回去會變成「沒有規則＝整個曲庫」。回錯誤，畫面會說規則壞了。
    match serde_json::from_str::<SmartSpec>(&json) {
        Ok(spec) => validate(&spec).map(Some).map_err(|e| bad_spec(&format!("這個智慧歌單的規則讀不了（{e}），請重新設定規則"))),
        Err(_) => Err(bad_spec("這個智慧歌單存的規則壞掉了，請重新設定規則")),
    }
}

fn bad_spec(msg: &str) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(msg.to_string())))
}

/// 存規格：驗證過才寫入，並把這個歌單標成智慧歌單、清掉舊版規則表裡的列。
pub fn save_spec(conn: &mut rusqlite::Connection, playlist_id: i64, spec: &SmartSpec) -> Result<SmartSpec, String> {
    let clean = validate(spec)?;
    let json = serde_json::to_string(&clean).map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let n = tx.execute("UPDATE playlists SET smart_json = ?1, is_smart = 1 WHERE id = ?2", rusqlite::params![json, playlist_id])
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("找不到這個歌單".into());
    }
    tx.execute("DELETE FROM smart_playlist_rules WHERE playlist_id = ?1", [playlist_id]).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(clean)
}

/// 讀規格：新版優先，沒有就從舊版規則換算。
pub fn spec_for(conn: &rusqlite::Connection, playlist_id: i64) -> rusqlite::Result<SmartSpec> {
    match load_spec(conn, playlist_id)? {
        Some(spec) => Ok(spec),
        None => from_legacy(conn, playlist_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{create_playlist, init_db, add_smart_playlist_rule};
    use crate::models::NewPlaylist;

    fn song(conn: &rusqlite::Connection, path: &str, genre: &str, year: i64, plays: i64, added: &str) -> i64 {
        conn.execute(
            "INSERT INTO songs (path, title, genre, year, play_count, added_at, duration_ms, file_mtime) VALUES (?1, ?1, ?2, ?3, ?4, ?5, 1000, 1)",
            rusqlite::params![path, genre, year, plays, added],
        ).unwrap();
        conn.last_insert_rowid()
    }

    fn rule(field: &str, op: &str, value: &str) -> SmartRule {
        SmartRule { field: field.into(), op: op.into(), value: value.into(), value2: None }
    }

    fn fixture() -> (rusqlite::Connection, i64) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        init_db(&conn).unwrap();
        let pl = create_playlist(&conn, &NewPlaylist { name: "smart".into(), sort_order: 9, is_smart: Some(1) }).unwrap();
        (conn, pl)
    }

    /// 完成條件：曲風包含 Rock、而且年份大於 2000、依播放次數取前 50 首。
    #[test]
    fn acceptance_rock_after_2000_top50_by_plays_and_reload() {
        let (mut conn, pl) = fixture();
        let mut expect = Vec::new();
        for i in 0..300 {
            let genre = if i % 2 == 0 { "Hard Rock" } else { "Jazz" };
            let year = 1995 + (i % 12);
            let id = song(&conn, &format!("C:\\M\\{i}.flac"), genre, year, i, "2024-01-01T00:00:00+00:00");
            if genre.contains("Rock") && year > 2000 { expect.push((i, id)); }
        }
        // 曲風包含 rock 也要不分大小寫找到
        song(&conn, "C:\\M\\lower.flac", "punk rock", 2005, 1000, "2024-01-01T00:00:00+00:00");
        let spec = SmartSpec {
            match_mode: "all".into(),
            rules: vec![rule("genre", "contains", "Rock"), rule("year", "gt", "2000")],
            folders: vec![],
            sort: Some(SmartSort { field: "play_count".into(), dir: "desc".into() }),
            limit: Some(50),
        };
        save_spec(&mut conn, pl, &spec).unwrap();
        let reloaded = spec_for(&conn, pl).unwrap();
        assert_eq!(reloaded, validate(&spec).unwrap(), "關掉重開讀回的規格一樣");
        let songs = query(&conn, &reloaded, 500, 0).unwrap();
        let mut want: Vec<i64> = expect.iter().map(|(plays, _)| *plays).collect();
        want.push(1000);
        want.sort_by(|a, b| b.cmp(a));
        want.truncate(50);
        let got: Vec<i64> = songs.iter().map(|s| s.play_count).collect();
        assert_eq!(got, want);
        assert!(songs.iter().all(|s| s.genre.as_deref().unwrap().to_lowercase().contains("rock") && s.year.unwrap() > 2000));
        // 重算一致
        let again: Vec<i64> = query(&conn, &spec_for(&conn, pl).unwrap(), 500, 0).unwrap().iter().map(|s| s.id).collect();
        assert_eq!(again, songs.iter().map(|s| s.id).collect::<Vec<_>>());
        // 上限 50 套在分頁之前：第二頁是空的
        assert!(query(&conn, &reloaded, 500, 500).unwrap().is_empty());
        assert_eq!(query(&conn, &reloaded, 20, 40).unwrap().len(), 10);
    }

    #[test]
    fn any_match_between_and_folders() {
        let (conn, _) = fixture();
        song(&conn, "C:\\Music\\a.flac", "Pop", 1990, 0, "2023-05-01T10:00:00+00:00");
        song(&conn, "C:\\Music\\sub\\b.flac", "Jazz", 2001, 0, "2023-06-15T10:00:00+00:00");
        song(&conn, "C:\\Music2\\c.flac", "Pop", 2005, 0, "2023-07-01T10:00:00+00:00");
        song(&conn, "D:/other/d_%.flac", "Jazz", 2010, 0, "2024-01-01T10:00:00+00:00");
        let mut spec = SmartSpec { match_mode: "any".into(), rules: vec![rule("genre", "eq", "pop"), rule("year", "gt", "2008")], ..Default::default() };
        let titles = |spec: &SmartSpec| -> Vec<String> { query(&conn, &validate(spec).unwrap(), 100, 0).unwrap().into_iter().map(|s| s.path).collect() };
        let mut got = titles(&spec);
        got.sort();
        assert_eq!(got, vec!["C:\\Music2\\c.flac", "C:\\Music\\a.flac", "D:/other/d_%.flac"]);
        // 以資料夾為來源：C:\Music 不能吃到 C:\Music2
        spec.folders = vec!["C:\\Music\\".into()];
        spec.rules.clear();
        let mut got = titles(&spec);
        got.sort();
        assert_eq!(got, vec!["C:\\Music\\a.flac", "C:\\Music\\sub\\b.flac"]);
        spec.folders = vec!["D:/other".into()];
        assert_eq!(titles(&spec), vec!["D:/other/d_%.flac"]);
        // 日期介於含頭尾兩天；數字介於可以顛倒填
        let spec = SmartSpec { rules: vec![SmartRule { field: "added_at".into(), op: "between".into(), value: "2023-06-15".into(), value2: Some("2023-07-01".into()) }], ..Default::default() };
        let mut got = titles(&spec);
        got.sort();
        assert_eq!(got, vec!["C:\\Music2\\c.flac", "C:\\Music\\sub\\b.flac"]);
        let spec = SmartSpec { rules: vec![SmartRule { field: "year".into(), op: "between".into(), value: "2006".into(), value2: Some("2000".into()) }], ..Default::default() };
        let mut got = titles(&spec);
        got.sort();
        assert_eq!(got, vec!["C:\\Music2\\c.flac", "C:\\Music\\sub\\b.flac"]);
    }

    #[test]
    fn validation_rejects_anything_outside_whitelist() {
        let bad = |rules: Vec<SmartRule>| validate(&SmartSpec { rules, ..Default::default() }).is_err();
        assert!(bad(vec![rule("title; DROP TABLE songs", "eq", "x")]));
        assert!(bad(vec![rule("title", "gt", "x")]), "文字欄不能用大於");
        assert!(bad(vec![rule("year", "contains", "x")]), "數字欄不能用包含");
        assert!(bad(vec![rule("year", "gt", "abc")]));
        assert!(bad(vec![rule("added_at", "gt", "2024-13-40")]));
        assert!(bad(vec![rule("year", "between", "1")]), "介於要兩個值");
        assert!(validate(&SmartSpec { match_mode: "xor".into(), ..Default::default() }).is_err());
        assert!(validate(&SmartSpec { limit: Some(0), ..Default::default() }).is_err());
        assert!(validate(&SmartSpec { sort: Some(SmartSort { field: "id) ; --".into(), dir: "asc".into() }), ..Default::default() }).is_err());
        // 值裡的 SQL 字元只是字串
        let (conn, _) = fixture();
        song(&conn, "C:\\x.flac", "a' OR '1'='1", 2000, 0, "2024-01-01T00:00:00+00:00");
        song(&conn, "C:\\y.flac", "Pop", 2000, 0, "2024-01-01T00:00:00+00:00");
        let spec = validate(&SmartSpec { rules: vec![rule("genre", "eq", "a' OR '1'='1")], ..Default::default() }).unwrap();
        assert_eq!(query(&conn, &spec, 10, 0).unwrap().len(), 1);
    }

    #[test]
    fn legacy_rules_convert_and_keep_old_order() {
        let (conn, pl) = fixture();
        add_smart_playlist_rule(&conn, pl, "play_count", ">", "0").unwrap();
        add_smart_playlist_rule(&conn, pl, "genre", "=", "Rock").unwrap();
        add_smart_playlist_rule(&conn, pl, "bogus", "=", "x").unwrap();
        let spec = spec_for(&conn, pl).unwrap();
        assert_eq!(spec.rules, vec![rule("play_count", "gt", "0"), rule("genre", "eq", "Rock")]);
        assert_eq!(spec.sort.as_ref().unwrap().field, "play_count");
        // 「最近加入」的舊規則（added_at > ''）代表全部
        let (conn2, pl2) = fixture();
        add_smart_playlist_rule(&conn2, pl2, "added_at", ">", "").unwrap();
        let spec2 = spec_for(&conn2, pl2).unwrap();
        assert!(spec2.rules.is_empty());
        assert_eq!(spec2.sort.unwrap().field, "added_at");
        // 數字「等於」換成介於 v～v；「不等於」不能默默略過（會變成整個曲庫）
        let (conn3, pl3) = fixture();
        add_smart_playlist_rule(&conn3, pl3, "play_count", "=", "0").unwrap();
        assert_eq!(spec_for(&conn3, pl3).unwrap().rules, vec![SmartRule { field: "play_count".into(), op: "between".into(), value: "0".into(), value2: Some("0".into()) }]);
        let (conn4, pl4) = fixture();
        add_smart_playlist_rule(&conn4, pl4, "play_count", "!=", "0").unwrap();
        assert!(spec_for(&conn4, pl4).is_err());
    }

    #[test]
    fn corrupt_saved_spec_is_an_error_not_the_whole_library() {
        let (conn, pl) = fixture();
        conn.execute("UPDATE playlists SET smart_json = '{broken', is_smart = 1 WHERE id = ?1", [pl]).unwrap();
        let err = spec_for(&conn, pl).unwrap_err().to_string();
        assert!(err.contains("壞掉"), "{err}");
    }
}
