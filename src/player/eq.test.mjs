import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  EQ_BANDS, EQ_HZ, EQ_LABELS, EQ_USABLE_RATIO, EQ_AXIS_MAX_HZ, EQ_RATE_MIN_HZ, EQ_RATE_MAX_HZ, EQ_DISPLAY_FALLBACK_HZ,
  migrateBands, parsePresets, mergeSeeds, seedPresets, SEED_VERSION, clampDb, flatBands,
  bandUsable, usableMask, effectiveEqRate, formatKhz,
} from './eq.ts';
import { parseSession } from './session.ts';

assert.equal(EQ_BANDS, 20);
assert.deepEqual(EQ_HZ, [31, 43, 63, 87, 125, 175, 250, 350, 500, 700, 1000, 1400, 2000, 2800, 4000, 5600, 8000, 11200, 16000, 22000]);
assert.equal(EQ_LABELS.length, 20);
assert.equal(EQ_LABELS[1], '43');
assert.equal(EQ_LABELS[19], '22K');
assert.equal(flatBands().length, 20);

// 舊版 10 段：端點保留，中間依對數頻率內插，目標為新 20 點。
const old = [4, 3, 2, 1, 0, 0, 0, 0, 0, 6];
const m = migrateBands(old);
assert.equal(m.length, 20);
assert.equal(m[0], 4, '31Hz takes the 32Hz value');
assert.equal(m[1], 3.6, '43Hz between 32 and 64');
assert.equal(m[2], 3.0, '63Hz');
assert.equal(m[3], 2.5, '87Hz lands between 64 and 125');
assert.equal(m[4], 2, '125Hz unchanged');
assert.equal(m[5], 1.5, '175Hz');
assert.equal(m[6], 1, '250Hz');
assert.equal(m[7], 0.5, '350Hz');
for (let i = 8; i <= 16; i += 1) assert.equal(m[i], 0, `${EQ_HZ[i]}Hz`);
assert.equal(m[17], 2.9, '11.2k');
assert.equal(m[18], 6, '16k unchanged');
assert.equal(m[19], 6, '22k takes the 16k value');
assert.equal(migrateBands([1, 2, 3]), null, 'unknown length is rejected');
assert.equal(migrateBands(Array(19).fill(0)), null, 'length 19 is rejected');
assert.equal(migrateBands(Array(21).fill(0)), null, 'length 21 is rejected');
assert.equal(migrateBands('x'), null, 'non-array is rejected');
assert.equal(clampDb(40), 15);
assert.equal(clampDb('x'), 0);

// 舊版 18 段：18 個頻點原值保留（不經內插）；43 Hz 依對數頻率內插；22 kHz 延續 16 kHz。
const OLD18 = [31, 63, 87, 125, 175, 250, 350, 500, 700, 1000, 1400, 2000, 2800, 4000, 5600, 8000, 11200, 16000];
const v18 = [6, -2, ...Array(15).fill(0), -5];
assert.equal(v18.length, 18);
assert.deepEqual(migrateBands(v18), [6, 2.3, -2, ...Array(15).fill(0), -5, -5]);
const t43 = Math.log(43 / 31) / Math.log(63 / 31);
assert.ok(Math.abs(t43 - 0.4614) < 1e-4);

const arbitrary18 = [1.5, -3, 4.2, 0.3, -7.7, 12, -15, 9.9, 0, -0.1, 2.5, -2.5, 6, 6.1, -8, 14.9, -14.9, 3.3];
const a20 = migrateBands(arbitrary18);
assert.equal(a20.length, 20);
OLD18.forEach((hz, k) => {
  assert.equal(a20[EQ_HZ.indexOf(hz)], arbitrary18[k], `${hz}Hz keeps the old 18-band value`);
});
assert.equal(a20[1], clampDb(1.5 + (-3 - 1.5) * t43), '43Hz interpolated');
assert.equal(a20[19], a20[18], '22k equals 16k');

// 非有限、超界值在 18／20 段都經 clampDb。
const wild18 = [NaN, Infinity, -Infinity, 40, -40, 'x', null, 1.26, ...Array(10).fill(0)];
const w18 = migrateBands(wild18);
assert.equal(w18.length, 20);
assert.deepEqual(w18.slice(0, 3), [0, 0, 0], 'NaN／Infinity → 0，43Hz 由兩個 0 內插');
assert.equal(w18[3], 0, '-Infinity → 0');
assert.equal(w18[4], 15, '40 → 15');
assert.equal(w18[5], -15, '-40 → -15');
assert.equal(w18[6], 0, "'x' → 0");
assert.equal(w18[8], 1.3, '1.26 → 1.3');
assert.ok(w18.every((v) => Number.isFinite(v) && Math.abs(v) <= 15));
const wild20 = [NaN, Infinity, 40, -40, 'x', 1.26, ...Array(14).fill(2)];
assert.deepEqual(migrateBands(wild20), [0, 0, 15, -15, 0, 1.3, ...Array(14).fill(2)]);
const ok20 = Array.from({ length: 20 }, (_, i) => (i % 2 ? -1 : 1) * (i / 2));
assert.deepEqual(migrateBands(ok20), ok20.map(clampDb), '20 段逐項 clampDb，其餘不變');

// 舊 session（10 段、18 段）不能被重置成平直，其他欄位不受遷移影響。
const s = parseSession(JSON.stringify({ eq: old, preamp: -14 }));
assert.equal(s.eq.length, 20);
assert.equal(s.eq[0], 4);
assert.equal(s.preamp, -14, 'preamp range is now ±15');
assert.equal(s.eqEnabled, true, 'missing flag means on');
assert.equal(parseSession(JSON.stringify({ eqEnabled: false })).eqEnabled, false);
const s18 = parseSession(JSON.stringify({ eq: v18, eqEnabled: false, preamp: -4.5, volume: 0.3, fx: { tempo: 0.8 } }));
assert.deepEqual(s18.eq, [6, 2.3, -2, ...Array(15).fill(0), -5, -5]);
assert.equal(s18.eqEnabled, false);
assert.equal(s18.preamp, -4.5);
assert.equal(s18.volume, 0.3);
assert.equal(s18.fx.tempo, 0.8);
assert.equal(parseSession(JSON.stringify({ eq: Array(19).fill(1) })).eq.length, 20, 'bad length falls back to flat 20');

// 舊預設（10 段、18 段）要換算保留，不可被過濾掉；名稱、前級、綁定原樣保留。
const presets = parsePresets(JSON.stringify([
  { name: '我的', bands: old },
  { name: '', bands: old },
  { name: '壞', bands: [1] },
  { name: '十八', bands: v18, preamp: -3.5, bind: { kind: 'album', value: 'Blue' } },
]));
assert.deepEqual(presets.map((p) => p.name), ['我的', '十八']);
assert.equal(presets[0].bands.length, 20);
assert.deepEqual(presets[1].bands, [6, 2.3, -2, ...Array(15).fill(0), -5, -5]);
assert.equal(presets[1].preamp, -3.5);
assert.deepEqual(presets[1].bind, { kind: 'album', value: 'Blue' });
assert.ok(seedPresets().every((p) => p.bands.length === 20));

// 第一次執行：全部種子。
const first = mergeSeeds([], null);
assert.ok(first.presets.length >= 10 && first.changed);
// 從第一版升級：使用者刪掉的「人聲」不補回，同名覆寫的「重低音」不動。
const mine = { name: '重低音', bands: Array(20).fill(1) };
const up = mergeSeeds([mine], null);
assert.ok(!up.presets.some((p) => p.name === '人聲'));
assert.deepEqual(up.presets.find((p) => p.name === '重低音').bands, mine.bands);
assert.ok(up.presets.some((p) => p.name === '搖滾'));
// 已升級過就不再動；種子版本不因本任務改變。
assert.equal(SEED_VERSION, '2');
assert.equal(mergeSeeds([mine], SEED_VERSION).changed, false);

// 可用條件：與後端同一組向量（44100→19、48000→20、96000→20；45833／45834 邊界）。
const count = (fs) => usableMask(fs).filter(Boolean).length;
assert.equal(count(44100), 19);
assert.equal(count(48000), 20);
assert.equal(count(96000), 20);
assert.deepEqual(usableMask(44100), EQ_HZ.map((hz) => hz !== 22000));
assert.equal(bandUsable(22000, 45833), false);
assert.equal(bandUsable(22000, 45834), true);
assert.equal(bandUsable(16000, 33333), false);
assert.equal(bandUsable(16000, 33334), true);

// 停用段保留意圖：可用遮罩只用於畫面，不改寫向量。
const intent = migrateBands(v18);
const before = intent.slice();
usableMask(44100);
assert.deepEqual(intent, before);
assert.equal(intent[19], -5, '44.1k 下 22 kHz 的值仍保留');

// 畫面用取樣率：null／超界以 48 kHz 顯示；有效快照率原樣使用。
assert.equal(EQ_DISPLAY_FALLBACK_HZ, 48000);
assert.equal(effectiveEqRate(null), 48000);
assert.equal(effectiveEqRate(undefined), 48000);
assert.equal(effectiveEqRate(7999), 48000);
assert.equal(effectiveEqRate(384001), 48000);
assert.equal(effectiveEqRate(44100), 44100);
assert.equal(effectiveEqRate(96000), 96000);
assert.equal(effectiveEqRate(8000), 8000);
assert.equal(effectiveEqRate(384000), 384000);
assert.equal(formatKhz(44100), '44.1 kHz');
assert.equal(formatKhz(21168), '21.2 kHz');
assert.equal(formatKhz(22000), '22 kHz');

// 跨端一致：前端頻率表與常數必須與 src-tauri/src/eq.rs 相同。
const rs = readFileSync(new URL('../../src-tauri/src/eq.rs', import.meta.url), 'utf8');
const table = rs.match(/pub const EQ_HZ: \[f32; BANDS\] = \[([\s\S]*?)\];/);
assert.ok(table, 'eq.rs EQ_HZ not found');
const rsHz = table[1].split(',').map((x) => x.trim()).filter(Boolean).map(Number);
assert.deepEqual(rsHz, EQ_HZ, 'eq.rs 與 eq.ts 的 EQ_HZ 必須逐項相等');
const rsConst = (name) => {
  const hit = rs.match(new RegExp(`pub const ${name}: \\w+ = ([\\d_.]+);`));
  assert.ok(hit, `eq.rs ${name} not found`);
  return Number(hit[1].replaceAll('_', ''));
};
assert.equal(rsConst('BANDS'), EQ_BANDS);
assert.equal(rsConst('USABLE_RATIO'), EQ_USABLE_RATIO);
assert.equal(rsConst('PREVIEW_MAX_HZ'), EQ_AXIS_MAX_HZ);
assert.equal(rsConst('PREVIEW_MIN_RATE_HZ'), EQ_RATE_MIN_HZ);
assert.equal(rsConst('PREVIEW_MAX_RATE_HZ'), EQ_RATE_MAX_HZ);
console.log('eq tests ok');
