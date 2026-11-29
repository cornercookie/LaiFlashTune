import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  allocateToken, shouldResend, resendPendingIfNeeded, shouldHandleTrackChange, commitEnqueueIfCurrent,
} from './nextResend.ts';

const shell = readFileSync(new URL('./Shell.tsx', import.meta.url), 'utf8');

// 1. allocateToken：清空後不回頭，且一定大於 resumeToken
assert.equal(allocateToken(5, 3), 6, 'lastIssued 較大時仍從 lastIssued 往下發');
assert.equal(allocateToken(2, 7), 8, 'resumeToken 較大時從 resumeToken 往下發');

// 2. shouldResend：epoch 相同、沒有 pending 都不重送
const pending = { songId: 42, token: 9, fromQueue: false };
assert.equal(shouldResend(4, 4, pending), false, 'epoch 相同不重送');
assert.equal(shouldResend(5, 4, null), false, 'epoch 不同但沒有 pending 不重送');
assert.equal(shouldResend(5, 4, pending), true, 'epoch 不同且有 pending 才重送');

// 2-1. shouldHandleTrackChange：自動換歌、手動同曲點播、電台與未變 play_seq
const change = {
  kind: 'file', songId: 9, activeId: 8, playSeq: 12, lastPlaySeq: 11,
  nowToken: 4, manualLoadToken: null, loadedToken: 0,
};
assert.equal(shouldHandleTrackChange(change), true, '一般自動換歌（song_id 不同）');
assert.equal(
  shouldHandleTrackChange({ ...change, songId: 8, manualLoadToken: 4, nowToken: 4, loadedToken: 4 }),
  true,
  '手動點播同曲、now_token 等於手動 token、loaded_token 也是手動 token、play_seq 新',
);
assert.equal(
  shouldHandleTrackChange({ ...change, songId: 8, manualLoadToken: 4, nowToken: 4, loadedToken: 3 }),
  false,
  '手動 token 配對但載入失敗（loadedToken 不同）→ false',
);
assert.equal(
  shouldHandleTrackChange({ ...change, songId: 8, manualLoadToken: 5, nowToken: 5, loadedToken: 5 }),
  true,
  '先前載入失敗（loadedToken 為舊值 3）後，以新 token 5 重試成功（loadedToken 與 nowToken 皆為 5）→ true',
);
assert.equal(
  shouldHandleTrackChange({ ...change, songId: 8 }),
  false,
  '同曲但手動 token 為 null',
);
assert.equal(shouldHandleTrackChange({ ...change, kind: 'radio' }), false, '電台不處理');
assert.equal(shouldHandleTrackChange({ ...change, playSeq: 11 }), false, 'play_seq 未變不處理');

// 3. resendPendingIfNeeded 行為測試（假依賴 + 可控制的 Promise）
const makeGate = () => {
  let resolve;
  const promise = new Promise((res) => { resolve = res; });
  return { promise, resolve };
};
const pathA = 'C:\\music\\A.mp3';

// 3-1 epoch 相同 → 完全不呼叫 setNext，也不動 acked
{
  let acked = 4;
  let sends = 0;
  const result = await resendPendingIfNeeded({
    snapshotEpoch: 4,
    getAckedEpoch: () => acked,
    setAckedEpoch: (e) => { acked = e; },
    getPending: () => ({ ...pending }),
    findPath: () => pathA,
    setNext: async () => { sends += 1; },
  });
  assert.equal(result, 'skipped');
  assert.equal(sends, 0, 'epoch 相同時不得呼叫 setNext');
  assert.equal(acked, 4);
}

// 3-2 epoch 不同、有 pending → 送一次，沿用原 token（不遞增），之後確認 epoch
{
  let acked = 4;
  const sends = [];
  const result = await resendPendingIfNeeded({
    snapshotEpoch: 5,
    getAckedEpoch: () => acked,
    setAckedEpoch: (e) => { acked = e; },
    getPending: () => ({ ...pending }),
    findPath: (songId) => (songId === pending.songId ? pathA : null),
    setNext: async (path, songId, token) => { sends.push({ path, songId, token }); },
  });
  assert.equal(result, 'sent');
  assert.equal(sends.length, 1, '只送一次');
  assert.deepEqual(sends[0], { path: pathA, songId: 42, token: 9 });
  assert.equal(acked, 5, '送出後確認本輪 epoch');
}

// 3-3 setNext 尚未完成時換掉 pending（手動載入／新排入）→ stale，不確認 epoch
for (const replacement of [
  { songId: 77, token: 10, fromQueue: false },       // 換歌
  { songId: 42, token: 10, fromQueue: false },       // 同曲但換 token
  null,                                              // 待播被清掉
]) {
  let acked = 4;
  let current = { ...pending };
  const gate = makeGate();
  let signalSend;
  const sent = new Promise((resolve) => { signalSend = resolve; });
  const resultPromise = resendPendingIfNeeded({
    snapshotEpoch: 5,
    getAckedEpoch: () => acked,
    setAckedEpoch: (e) => { acked = e; },
    getPending: () => current,
    findPath: () => pathA,
    setNext: () => { signalSend(); return gate.promise; },
  });
  await sent;
  current = replacement;
  gate.resolve();
  assert.equal(await resultPromise, 'stale', 'pending 被換掉時不得寫回');
  assert.equal(acked, 4, 'stale 時不得覆寫已確認的 epoch');
}

// 3-4 連續兩次呼叫：第一次已確認 epoch，第二次同輪不再送
{
  let acked = null;
  let sends = 0;
  const deps = {
    snapshotEpoch: 7,
    getAckedEpoch: () => acked,
    setAckedEpoch: (e) => { acked = e; },
    getPending: () => ({ ...pending }),
    findPath: () => pathA,
    setNext: async () => { sends += 1; },
  };
  assert.equal(await resendPendingIfNeeded(deps), 'sent');
  assert.equal(await resendPendingIfNeeded(deps), 'skipped');
  assert.equal(sends, 1, '同一輪不重送第二次');
  assert.equal(acked, 7);
}

// 3-5 找不到 path 只確認 epoch；setNext 失敗照原本寬容語意仍視為已送出
{
  let acked = 4;
  let sends = 0;
  const result = await resendPendingIfNeeded({
    snapshotEpoch: 6,
    getAckedEpoch: () => acked,
    setAckedEpoch: (e) => { acked = e; },
    getPending: () => ({ ...pending }),
    findPath: () => null,
    setNext: async () => { sends += 1; },
  });
  assert.equal(result, 'skipped');
  assert.equal(sends, 0);
  assert.equal(acked, 6, '找不到 path 仍需確認 epoch');
}
{
  let acked = 4;
  const result = await resendPendingIfNeeded({
    snapshotEpoch: 8,
    getAckedEpoch: () => acked,
    setAckedEpoch: (e) => { acked = e; },
    getPending: () => ({ ...pending }),
    findPath: () => pathA,
    setNext: async () => { throw new Error('ipc failed'); },
  });
  assert.equal(result, 'sent', 'setNext 失敗仍視為已送出');
  assert.equal(acked, 8);
}

// 3-6. commitEnqueueIfCurrent：世代由呼叫端傳入，送出前／await 後都核對
{
  let commits = 0;
  const result = await commitEnqueueIfCurrent({
    generation: 3,
    getGeneration: () => 3,
    setNext: async () => {},
    commit: () => { commits += 1; },
  });
  assert.equal(result, 'committed');
  assert.equal(commits, 1, '世代不變要寫回一次');
}
{
  let sends = 0;
  let commits = 0;
  const result = await commitEnqueueIfCurrent({
    generation: 3,
    getGeneration: () => 4, // 呼叫前世代已改變
    setNext: async () => { sends += 1; },
    commit: () => { commits += 1; },
  });
  assert.equal(result, 'superseded', '呼叫前世代已變 → 不送出');
  assert.equal(sends, 0, '呼叫前世代已變不得呼叫 setNext');
  assert.equal(commits, 0, '呼叫前世代已變不得寫回');
}
{
  let generation = 3;
  let commits = 0;
  const gate = makeGate();
  let signalSend;
  const sent = new Promise((resolve) => { signalSend = resolve; });
  const resultPromise = commitEnqueueIfCurrent({
    generation: 3,
    getGeneration: () => generation,
    setNext: () => { signalSend(); return gate.promise; },
    commit: () => { commits += 1; },
  });
  await sent;
  generation = 4; // 等待 playerSetNext 期間發生手動載入
  gate.resolve();
  assert.equal(await resultPromise, 'stale', '世代改變不得寫回');
  assert.equal(commits, 0, 'stale 時不得確認舊 epoch／待播');
}
{
  let commits = 0;
  const result = await commitEnqueueIfCurrent({
    generation: 5,
    getGeneration: () => 5,
    setNext: async () => { throw new Error('ipc failed'); },
    commit: () => { commits += 1; },
  });
  assert.equal(result, 'committed', 'setNext 失敗仍照原本寬容語意寫回');
  assert.equal(commits, 1);
}

// 4. Shell 原始碼結構檢查
assert.equal(
  (shell.match(/issueLoadToken\(/g) ?? []).length >= 3,
  true,
  'playSong、open()、拖放 ghost 分支都要呼叫 issueLoadToken',
);
const playerLoadCalls = shell.match(/await playerLoad\([^\n]*/g) ?? [];
assert.ok(playerLoadCalls.length >= 3, '找不到三處 playerLoad');
for (const call of playerLoadCalls) {
  assert.ok(!call.includes('resumeToken.current'), `playerLoad 不得直接帶 resumeToken.current：${call.trim()}`);
}
assert.ok(
  !shell.includes('playerLoad(first, 0, resumeToken.current)'),
  '拖放 ghost 分支不得沿用尚未遞增的 token',
);
assert.ok(
  !shell.includes('playerLoad(path, 0, resumeToken.current)'),
  'open() ghost 分支不得沿用尚未遞增的 token',
);
assert.ok(
  !shell.includes('playerLoad(song.path, songId, resumeToken.current)'),
  'playSong 不得沿用尚未遞增的 token',
);
assert.ok(!shell.includes('resumeToken.current += 1'), '載入 token 不得再用手動 +1');

const enqueueStart = shell.indexOf('const enqueueNext = async (current: Song, status: EngineSnapshot, gen = resumeToken.current) =>');
const enqueueEnd = shell.indexOf('const t = setInterval', enqueueStart);
assert.ok(enqueueStart >= 0 && enqueueEnd > enqueueStart, '找不到 enqueueNext');
const enqueueBody = shell.slice(enqueueStart, enqueueEnd);
assert.ok(
  enqueueBody.includes('allocateToken(lastIssuedTokenRef.current, resumeToken.current)'),
  '新排入的 token 必須用 allocateToken',
);
assert.ok(
  enqueueBody.includes('lastIssuedTokenRef.current = nextToken'),
  '新排入後要更新工作階段最大 token',
);
assert.ok(
  shell.includes('lastIssuedTokenRef.current = Math.max(lastIssuedTokenRef.current, token)'),
  'playSong 發出的 token 也要計入最大 token',
);
assert.ok(!shell.includes('requestedTokenRef.current = 0'), '清空待播不得把 token 計數歸零');
assert.ok(shell.includes('requestedTokenRef.current = null'), '清空待播要標記為沒有已要求待播');

// IS2#4：新的載入／排入統一配發 token，不得直接拿目前的 resumeToken 再送。
assert.match(
  shell,
  /const issueLoadToken = \(\) => \{[\s\S]*?resumeToken\.current = allocateToken\(lastIssuedTokenRef\.current, resumeToken\.current\);[\s\S]*?lastIssuedTokenRef\.current = resumeToken\.current;[\s\S]*?return resumeToken\.current;\s*\};/,
  'issueLoadToken 必須從工作階段已發出最大 token + 1 配發',
);
const restorePrepareGuard = shell.indexOf('if (token === resumeToken.current) {', shell.indexOf('const token = tokenAtStart'));
const prepareAt = shell.indexOf('await playerPrepare(');
assert.ok(restorePrepareGuard >= 0 && prepareAt > restorePrepareGuard, 'restore 的 playerPrepare 必須保留 token 守衛');

assert.ok(enqueueBody.includes('playerSetNext('), 'enqueueNext 要有 playerSetNext');
assert.match(
  enqueueBody,
  /commitEnqueueIfCurrent\(\{\s*generation: gen,\s*getGeneration: \(\) => resumeToken\.current,[\s\S]*?playerSetNext\([\s\S]*?nextClearEpochRef\.current = status\.next_clear_epoch;/,
  'await 後要經 commitEnqueueIfCurrent 核對載入世代才寫回 epoch',
);
assert.ok(enqueueBody.includes("if (committed === 'stale') return;"), '世代改變時不得寫回舊待播');

// IC1#5：三處手動載入都要在 issueLoadToken 之後清掉舊待播。
const section = (startText, endText, label) => {
  const start = shell.indexOf(startText);
  const end = shell.indexOf(endText, start);
  assert.ok(start >= 0 && end > start, `找不到 ${label}`);
  const body = shell.slice(start, end);
  const issueAt = body.indexOf('const token = issueLoadToken();');
  const clearAt = body.indexOf('nextRequestedRef.current = null', issueAt);
  assert.ok(issueAt >= 0 && clearAt > issueAt, `${label} 在 issueLoadToken 後清掉舊待播`);
  assert.ok(
    body.indexOf('manualLoadTokenRef.current = token;', issueAt) > issueAt,
    `${label} 在 issueLoadToken 後記下手動載入 token`,
  );
};
section('const playSong = async (song: Song, list = shown) => {', 'playSongRef.current = playSong;', 'playSong');
section('const open = async (path: string) => {', 'takeOpenedFile().then', 'open()');
section('const handleDrop = async (e: React.DragEvent<HTMLDivElement>) => {', 'const jumpToPlaying =', '拖放 ghost 分支');

// 輪詢不重疊：busy 旗標擋住重入，finally 清旗標。
assert.ok(shell.includes('const pollBusyRef = useRef(false)'), '輪詢要有 busy 旗標');
assert.match(shell, /if \(pollBusyRef\.current\) return;/, '上一輪未結束直接 return');
assert.match(shell, /finally \{ pollBusyRef\.current = false; \}/, 'finally 要清 busy 旗標');

// 重送改走可注入函式；tokenSongRef 登記仍在呼叫前，輪詢尾端不再直接 await playerSetNext。
assert.ok(shell.includes('resendPendingIfNeeded('), '重送要呼叫 resendPendingIfNeeded');
const changeStart = shell.indexOf('shouldHandleTrackChange({');
const outsideComment = shell.indexOf('// SP3：引擎自行清除了下一首', changeStart);
assert.ok(changeStart >= 0 && outsideComment > changeStart, '找不到換歌分支與其後的檢查註解');
const resendAt = shell.indexOf('resendPendingIfNeeded(');
assert.ok(resendAt > outsideComment, 'resendPendingIfNeeded 必須在換歌分支結束之後');
const changeBody = shell.slice(changeStart, outsideComment);
assert.ok(changeBody.includes('manualLoadTokenRef.current = null;'), '進入換歌分支要消耗手動載入 token');
assert.ok(changeBody.includes('loadedToken: s.loaded_token,'), '手動判斷要帶入 loaded_token');
assert.ok(
  /const gen = resumeToken\.current;[\s\S]*?await songPlayed\([\s\S]*?if \(resumeToken\.current !== gen\) return;[\s\S]*?await getLyrics\([\s\S]*?if \(resumeToken\.current !== gen\) return;[\s\S]*?await enqueueNext\(found, s, gen\);/.test(changeBody),
  '換歌分支在第一個 await 前取樣世代，之後每個 await 都核對',
);
assert.ok(!changeBody.includes('await enqueueNext(found, s);'), 'enqueueNext 必須帶入取樣世代');
assert.ok(!changeBody.includes('playerSetNext('), '換歌分支內不得殘留重送');
assert.ok(
  !shell.includes('s.loaded_token !== manualLoadTokenRef.current'),
  '不得因舊錯誤快照提前清掉手動載入 token（失敗 token 永遠配對不上 loaded_token）',
);

const resendEnd = shell.indexOf('if (!s.ended) endedRef.current = false;', resendAt);
assert.ok(resendEnd > resendAt, '找不到重送區塊結尾');
const pollTail = shell.slice(outsideComment, resendEnd);
assert.ok(pollTail.includes('tokenSongRef.current.set('), '重送前仍要登記 tokenSongRef');
assert.ok(!pollTail.includes('await playerSetNext('), '輪詢尾端不得直接 await playerSetNext');
assert.ok(pollTail.includes('getPending: () => nextRequestedRef.current'), '寫回前須能提供目前的 pending');

console.log('nextResend tests ok');
