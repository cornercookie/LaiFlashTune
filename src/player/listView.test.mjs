import assert from 'node:assert/strict';
import {
  buildRows, canReorder, layoutColumns, parseViewConfig, DEFAULT_VIEW, fillTemplate, rowKey, rowHeight,
  GROUP_HEIGHT, ROW_HEIGHT, ROW_HEIGHT_TWO_LINE, viewKey, sortSongs, cellText, secondLine,
} from './listView.ts';

const song = (id, over = {}) => ({
  id, path: `C:\\Music\\${over.album || 'A'}\\${id}.flac`, title: `t${id}`, artist: 'ar', album: 'A', album_artist: null,
  genre: 'Rock', year: 2001, duration_ms: 1000, file_mtime: 0, play_count: 0, start_ms: 0, end_ms: 0, ...over,
});

// 1. 不分組：每首一列，順序不變
{
  const list = [song(1), song(2), song(3)];
  const { rows, ordered } = buildRows(list, { group: 'none', template: '' });
  assert.equal(rows.length, 3);
  assert.deepEqual(rows.map((r) => r.song.id), [1, 2, 3]);
  assert.equal(ordered, list);
}

// 2. 依專輯分組：組順序 = 第一首出現的順序；組內保留原順序；首數與總長度正確
{
  const list = [song(1, { album: 'X' }), song(2, { album: 'Y' }), song(3, { album: 'X', duration_ms: 2500 }), song(4, { album: 'Y' })];
  const { rows, ordered } = buildRows(list, { group: 'album', template: '' });
  assert.deepEqual(rows.map((r) => r.kind === 'group' ? `G:${r.group.label}` : r.song.id), ['G:X', 1, 3, 'G:Y', 2, 4]);
  assert.deepEqual(ordered.map((s) => s.id), [1, 3, 2, 4]);
  const gx = rows[0].group;
  assert.equal(gx.count, 2);
  assert.equal(gx.totalMs, 3500);
  assert.equal(gx.year, 2001);
  // 曲目的 index 是攤平後的位置，用來播放與拖曳
  assert.deepEqual(rows.filter((r) => r.kind === 'track').map((r) => r.index), [0, 1, 2, 3]);
}

// 3. 收合一組：那組只剩標題列，其他組的列與 index 不受影響
{
  const list = [song(1, { album: 'X' }), song(2, { album: 'Y' }), song(3, { album: 'X' }), song(4, { album: 'Y' })];
  const xKey = buildRows(list, { group: 'album', template: '' }).rows[0].group.key;
  const { rows, ordered } = buildRows(list, { group: 'album', template: '' }, new Set([xKey]));
  assert.deepEqual(rows.map((r) => r.kind === 'group' ? `G:${r.group.label}:${r.collapsed}` : `${r.song.id}@${r.index}`), ['G:X:true', 'G:Y:false', '2@2', '4@3']);
  assert.equal(ordered.length, 4, '收合不影響播放順序');
}

// 4. 列高：組標題、單行、雙行各自固定
{
  assert.equal(rowHeight({ kind: 'group' }, false), GROUP_HEIGHT);
  assert.equal(rowHeight({ kind: 'track' }, false), ROW_HEIGHT);
  assert.equal(rowHeight({ kind: 'track' }, true), ROW_HEIGHT_TWO_LINE);
}

// 5. 其他分組範本與自訂範本
{
  const s = song(9, { album: 'Blue', album_artist: 'Band', artist: 'Solo', year: 1999, genre: 'Jazz', format: 'FLAC' });
  assert.equal(fillTemplate('%genre% / %year% / %albumartist% / %album% / %format% / %nope%', s), 'Jazz / 1999 / Band / Blue / FLAC / %nope%');
  assert.equal(fillTemplate('%year%', song(1, { year: null })), '未知年份');
  const list = [song(1, { year: 1999 }), song(2, { year: 2005 }), song(3, { year: 1999 })];
  assert.deepEqual(buildRows(list, { group: 'year', template: '' }).rows.filter((r) => r.kind === 'group').map((r) => r.group.label), ['1999', '2005']);
  const folder = buildRows([song(1, { path: 'C:\\M\\a\\1.flac' }), song(2, { path: 'C:\\M\\b\\2.flac' }), song(3, { path: 'C:\\M\\a\\3.flac' })], { group: 'folder', template: '' });
  assert.deepEqual(folder.rows.filter((r) => r.kind === 'group').map((r) => r.group.sub), ['C:\\M\\a', 'C:\\M\\b']);
  // CUE 虛擬曲目（路徑#曲號）歸到實體檔所在的資料夾
  const cue = buildRows([song(1, { path: 'C:\\M\\a\\disc.flac#1' }), song(2, { path: 'C:\\M\\a\\disc.flac#2' })], { group: 'folder', template: '' });
  assert.equal(cue.rows.filter((r) => r.kind === 'group').length, 1);
  const custom = buildRows(list, { group: 'custom', template: 'Y%year%' });
  assert.deepEqual(custom.rows.filter((r) => r.kind === 'group').map((r) => r.group.label), ['Y1999', 'Y2005']);
}

// 6. 拖曳排序：不分組可以；依專輯分組只能在組內；其他分組不行
{
  assert.equal(canReorder('none', null, null), true);
  assert.equal(canReorder('album', 'a', 'a'), true);
  assert.equal(canReorder('album', 'a', 'b'), false);
  assert.equal(canReorder('genre', 'a', 'a'), false);
}

// 7. 欄寬：900px 視窗的清單區（900 − 側欄 208 − 歌詞 260 = 432px）不會產生固定欄溢出
{
  const all = { ...DEFAULT_VIEW, columns: ['track', 'title', 'artist', 'album', 'album_artist', 'genre', 'year', 'duration', 'format', 'bitrate', 'sample_rate', 'play_count', 'last_played', 'file_mtime', 'filename'] };
  for (const width of [432, 692, 300, 1400]) {
    const { columns, grid } = layoutColumns(all, width);
    const fixed = grid.split(' ').filter((p) => p.endsWith('px')).reduce((n, p) => n + Number(p.replace('px', '')), 0);
    const flexCount = columns.filter((c) => c.flex).length;
    assert.ok(fixed + flexCount * 72 <= width || columns.length === 1, `${width}px：固定欄 ${fixed} + 文字欄 ${flexCount} 個超出`);
    assert.ok(columns.some((c) => c.key === 'title'), '歌名永遠留著');
  }
  // 寬度夠時全部顯示
  assert.equal(layoutColumns(all, 5000).columns.length, all.columns.length);
  // 預設欄位在 1000px 時跟改版前一樣全部顯示
  assert.equal(layoutColumns(DEFAULT_VIEW, 1000).columns.length, DEFAULT_VIEW.columns.length);
}

// 8. 設定的讀取：壞資料退回預設；不認得的欄位丟掉；欄寬夾在範圍內；key 規則
{
  assert.deepEqual(parseViewConfig('not json'), DEFAULT_VIEW);
  assert.deepEqual(parseViewConfig(null), DEFAULT_VIEW);
  const v = parseViewConfig(JSON.stringify({ group: 'genre', twoLine: true, columns: ['title', 'bogus', 'year', 'year'], widths: { title: 99999, year: -5, bogus: 3 } }));
  assert.equal(v.group, 'genre');
  assert.equal(v.twoLine, true);
  assert.deepEqual(v.columns, ['title', 'year']);
  assert.equal(v.widths.title, 600);
  assert.equal(v.widths.year, 32);
  assert.equal('bogus' in v.widths, false);
  assert.equal(parseViewConfig(JSON.stringify({ group: 'evil' })).group, 'none');
  assert.equal(viewKey(7), 'playlist_view:7');
  assert.equal(viewKey(null), 'playlist_view:default');
}

// 9. 列的身分：歌單列用 item_id，所以同一首出現兩次也分得開
{
  assert.equal(rowKey(song(5, { item_id: 77 })), 77);
  assert.equal(rowKey(song(5)), 5);
}

// 10. 前端排序與儲存格文字
{
  const list = [song(1, { year: 2010 }), song(2, { year: null }), song(3, { year: 1990 })];
  assert.deepEqual(sortSongs(list, 'year', 'asc').map((s) => s.id), [2, 3, 1]);
  assert.deepEqual(sortSongs(list, 'year', 'desc').map((s) => s.id), [1, 3, 2]);
  assert.equal(cellText('bitrate', song(1, { bitrate: 320 })), '320k');
  assert.equal(cellText('sample_rate', song(1, { sample_rate: 44100 })), '44.1k');
  assert.equal(cellText('filename', song(1, { path: 'D:\\x\\y.mp3' })), 'y.mp3');
  assert.equal(secondLine(song(1, { format: 'FLAC' })), 'ar · A · FLAC');
}

// 11. 10 萬首依專輯分組（約 1 萬組）要在一次 render 內做完。門檻 400ms 給慢機器留空間。
{
  const big = [];
  for (let i = 0; i < 100000; i++) big.push(song(i, { album: `Album ${i % 10000}`, path: `C:\\M\\${i % 10000}\\${i}.flac` }));
  const t0 = performance.now();
  const { rows, ordered } = buildRows(big, { group: 'album', template: '' });
  const ms = performance.now() - t0;
  assert.equal(ordered.length, 100000);
  assert.equal(rows.length, 110000);
  assert.ok(ms < 400, `10 萬首分組花了 ${ms.toFixed(1)}ms`);
  console.log(`# buildRows 100k/10k groups: ${ms.toFixed(1)}ms`);
}

console.log('listView tests passed');
