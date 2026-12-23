import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { ACTIONS, DEFAULT_HOTKEYS, actionFor, comboFromEvent, findConflicts, globalComboProblem, parseHotkeys, prettyCombo } from './hotkeys.ts';

// 動作清單跟 Rust hotkeys.rs 一致
const rust = readFileSync(new URL('../../src-tauri/src/hotkeys.rs', import.meta.url), 'utf8');
const block = rust.slice(rust.indexOf('pub const ACTIONS'), rust.indexOf('];', rust.indexOf('pub const ACTIONS')));
assert.deepEqual(ACTIONS.map((a) => a.key), [...block.matchAll(/"([a-z_0-9]+)"/g)].map((m) => m[1]));

const ev = (code, mods = {}) => ({ code, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...mods });
assert.equal(comboFromEvent(ev('KeyP', { ctrlKey: true, altKey: true })), 'Ctrl+Alt+KeyP');
assert.equal(comboFromEvent(ev('ArrowRight', { shiftKey: true, metaKey: true })), 'Shift+Win+ArrowRight');
assert.equal(comboFromEvent(ev('ControlLeft', { ctrlKey: true })), null, '只按修飾鍵不算');

// 改版前寫死的鍵是預設
assert.equal(actionFor(DEFAULT_HOTKEYS.local, 'Space'), 'play_pause');
assert.equal(actionFor(DEFAULT_HOTKEYS.local, 'Alt+ArrowRight'), 'next');
assert.deepEqual(DEFAULT_HOTKEYS.global, {}, '全域預設全部不綁');

// 讀設定：壞資料用預設；媒體鍵、不認得的動作丟掉；秒數夾在範圍內
assert.deepEqual(parseHotkeys('x'), parseHotkeys(null));
const h = parseHotkeys(JSON.stringify({ local: { stop: 'KeyS', bogus: 'KeyB', next: 'MediaTrackNext' }, global: { play_pause: 'Ctrl+Alt+KeyP' }, seekSeconds: 9999 }));
assert.deepEqual(h.local, { stop: 'KeyS' });
assert.deepEqual(h.global, { play_pause: 'Ctrl+Alt+KeyP' });
assert.equal(h.seekSeconds, 600);

// 衝突提示
const c = findConflicts({ local: { stop: 'KeyS', next: 'KeyS', mute: 'Enter' }, global: { prev: 'KeyS', next: 'Ctrl+KeyN', toggle_mini: 'Ctrl+KeyN' }, seekSeconds: 5 });
assert.match(c['local:stop'], /下一首/);
assert.match(c['local:next'], /停止/);
assert.match(c['local:mute'], /固定/);
assert.match(c['global:prev'], /Ctrl、Alt 或 Win/, '全域沒有修飾鍵');
assert.ok(c['global:next'] && c['global:toggle_mini']);
assert.equal(Object.keys(findConflicts(DEFAULT_HOTKEYS)).length, 0, '預設沒有衝突');

assert.equal(globalComboProblem('Ctrl+MediaPlayPause'), '媒體鍵交給系統媒體控制處理，不能設成快捷鍵');
assert.equal(globalComboProblem('F9'), null);
assert.equal(globalComboProblem('Win+KeyM'), null);
assert.equal(prettyCombo('Ctrl+Alt+KeyP'), 'Ctrl + Alt + P');
console.log('hotkeys tests passed');
