import { test } from 'node:test';
import assert from 'node:assert/strict';
import { describeAction, describeTrigger, rampSteps } from './scheduleText.ts';

test('trigger descriptions', () => {
  assert.equal(describeTrigger({ kind: 'weekly', days: [5, 1], time: '07:00' }), '每週一、五 07:00');
  assert.equal(describeTrigger({ kind: 'monthly', day: 31, time: '07:00' }), '每月 31 日 07:00（沒有這天的月份在月底）');
  assert.equal(describeTrigger({ kind: 'interval', minutes: 15, from: '09:00', to: null }), '每 15 分鐘（09:00–24:00）');
  assert.equal(describeTrigger({ kind: 'once', at: '2026-01-30T08:00' }), '2026-01-30 08:00 一次');
});

test('action descriptions', () => {
  assert.equal(describeAction({ kind: 'playPlaylist', playlistId: 3, alarm: true, volume: 0.6, rampSeconds: 90 }, () => '起床'), '播放「起床」，音量從 10% 在 90 秒內漸增到 60%');
  assert.equal(describeAction({ kind: 'shutdown' }), '關機（先倒數 60 秒，可以取消）');
});

test('ramp steps end at the target', () => {
  const s = rampSteps(0.1, 0.7, 1);
  assert.equal(s.length, 4);
  assert.equal(s[s.length - 1], 0.7);
  assert.ok(s.every((v, i) => i === 0 || v >= s[i - 1]));
  assert.deepEqual(rampSteps(0.5, 0.2, 0), [0.2]);
});
