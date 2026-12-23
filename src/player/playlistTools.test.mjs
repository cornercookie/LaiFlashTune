import assert from 'node:assert/strict';
import { reorderItems, filterAcross } from './playlistTools.ts';

const row = (item_id, title, extra = {}) => ({ id: item_id * 10, item_id, path: `C:/${title}.mp3`, title, artist: 'a', album: 'b', duration_ms: 1, file_mtime: 0, play_count: 0, start_ms: 0, end_ms: 0, ...extra });
const rows = [row(1, 'b', { year: 2000 }), row(2, 'a', { year: 1990 }), row(3, 'c', { year: 2010 })];

assert.deepEqual(reorderItems(rows, { kind: 'reverse' }), [3, 2, 1]);
assert.deepEqual(reorderItems(rows, { kind: 'sort', key: 'title', dir: 'asc' }), [2, 1, 3]);
assert.deepEqual(reorderItems(rows, { kind: 'sort', key: 'year', dir: 'desc' }), [3, 1, 2]);
// 打亂：結果是同一組 id 的排列；固定亂數時結果固定
const shuffled = reorderItems(rows, { kind: 'shuffle' }, () => 0);
assert.deepEqual([...shuffled].sort(), [1, 2, 3]);
assert.deepEqual(shuffled, [2, 3, 1]);
assert.throws(() => reorderItems([{ ...rows[0], item_id: undefined }], { kind: 'reverse' }));

const found = filterAcross([{ playlistId: 1, rows: [row(1, 'Hello')] }, { playlistId: 2, rows: [row(2, 'world'), row(3, 'HELLO again')] }], 'hello');
assert.deepEqual(found.map((r) => r.item_id), [1, 3]);
console.log('playlistTools tests passed');
