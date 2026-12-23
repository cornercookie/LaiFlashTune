import assert from 'node:assert/strict';
import { onSnapshot, onManualSwitch } from './listen.ts';

const snap = (playSeq, songId, ended = false, kind = 'file') => ({ kind, playSeq, songId, ended });

// 自然換曲：上一首算聽完
let r = onSnapshot(null, snap(1, 10));
assert.equal(r.complete, null);
r = onSnapshot(r.next, snap(1, 10));
assert.equal(r.complete, null, '同一個 play_seq 不重複記');
r = onSnapshot(r.next, snap(2, 11));
assert.equal(r.complete, 10);

// 手動換歌：播到 29% 算略過，之後新的 play_seq 不再記聽完
let m = onManualSwitch(r.next, 29_000, 100_000);
assert.equal(m.skip, 11);
r = onSnapshot(m.next, snap(3, 12));
assert.equal(r.complete, null);

// 手動換歌：播過 30% 不算略過也不算聽完
m = onManualSwitch(r.next, 30_000, 100_000);
assert.equal(m.skip, null);
assert.equal(onSnapshot(m.next, snap(4, 13)).complete, null);

// 順序模式播到最後停下：算聽完一次，之後再看到 ended 不重複
let L = onSnapshot(null, snap(5, 14)).next;
r = onSnapshot(L, snap(5, 14, true));
assert.equal(r.complete, 14);
assert.equal(onSnapshot(r.next, snap(5, 14, true)).complete, null);
// 已記過聽完，手動換歌不再記略過
assert.equal(onManualSwitch(r.next, 0, 100_000).skip, null);

// 電台不算；右鍵開啟的臨時歌曲（id 0）不記
L = onSnapshot(null, snap(6, 15)).next;
r = onSnapshot(L, snap(0, 0, false, 'radio'));
assert.equal(r.next.closed, true);
assert.equal(onSnapshot(r.next, snap(7, 16)).complete, null);
assert.equal(onManualSwitch({ songId: 0, playSeq: 8, closed: false }, 0, 1000).skip, null);
// 長度不明（0）不判略過
assert.equal(onManualSwitch({ songId: 3, playSeq: 9, closed: false }, 0, 0).skip, null);
console.log('listen tests passed');
