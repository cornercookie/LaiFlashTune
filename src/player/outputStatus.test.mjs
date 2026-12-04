import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { formatDetails, initialOutput, latestOutput, summarizeOutput } from './outputStatus.mjs';

test('snapshot keeps camelCase playback identity, Hermes receipts and output status', () => {
  const path = process.env.SONICLEDGER_OUTPUT_TEST_FIXTURE;
  const wire = path ? JSON.parse(readFileSync(path, 'utf8')) : {
    positionMs: 1240, nowToken: 7, nextToken: 10, nextClearEpoch: 2, playSeq: 3, isPlaying: true,
    manualLoadTokenHighWater: 7, lastManualLoadResult: { token: 7, outcome: 'loaded' },
    nextRequestResult: { token: 10, state: 'ready' },
    output: { requestedMode: 'wasapi_exclusive', activeMode: 'wasapi_shared', state: 'fallback', revision: 1 },
  };
  assert.equal(wire.positionMs, 1240);
  assert.equal(wire.nowToken, 7);
  assert.equal(wire.nextToken, 10);
  assert.equal(wire.nextClearEpoch, 2);
  assert.equal(wire.playSeq, 3);
  assert.equal(wire.isPlaying, true);
  assert.equal(wire.manualLoadTokenHighWater, 7);
  assert.deepEqual(wire.lastManualLoadResult, { token: 7, outcome: 'loaded' });
  assert.deepEqual(wire.nextRequestResult, { token: 10, state: 'ready' });
  assert.ok(!Object.hasOwn(wire, 'position_ms'));
  assert.equal(wire.output.requestedMode, 'wasapi_exclusive');
  assert.equal(wire.output.activeMode, 'wasapi_shared');
  assert.equal(wire.output.revision, 1);
});

test('older snapshots cannot replace confirmed output selections', () => {
  const accepted = { ...initialOutput, requestedMode: 'wasapi_exclusive', revision: 9 };
  assert.equal(latestOutput(accepted, { ...initialOutput, revision: 8 }), accepted);
  const ready = { ...accepted, state: 'ready', activeMode: 'wasapi_exclusive', revision: 10 };
  assert.equal(latestOutput(accepted, ready), ready);
});

test('footer status follows actual output and shows exact format and badge only as applicable', () => {
  const format = { channels: 2, sampleRateHz: 96000, containerBits: 32, validBits: 24, sampleType: 'pcm_int' };
  const ready = { ...initialOutput, requestedMode: 'wasapi_exclusive', activeMode: 'wasapi_exclusive',
    state: 'ready', activeFormat: format, bitPerfect: true };
  assert.deepEqual(summarizeOutput(ready), { mode: '獨佔', shortFormat: '96k／24bit', issue: '', bitPerfect: true });
  assert.equal(summarizeOutput(ready, true).mode, '切換中');
  assert.equal(summarizeOutput(ready, true).bitPerfect, false);
  assert.deepEqual(summarizeOutput({ ...initialOutput, activeFormat: format }), {
    mode: '共享', shortFormat: '', issue: '', bitPerfect: false,
  });
  assert.deepEqual(summarizeOutput({ ...ready, state: 'standby', activeMode: null }), {
    mode: '獨佔・待播', shortFormat: '', issue: '', bitPerfect: false,
  });
  assert.deepEqual(summarizeOutput({ ...initialOutput, state: 'unavailable' }), {
    mode: '無輸出', shortFormat: '', issue: '', bitPerfect: false,
  });
  const fallback = { ...ready, activeMode: 'wasapi_shared', state: 'fallback', bitPerfect: false,
    activeFormat: { ...format, sampleRateHz: 48000, validBits: 32, sampleType: 'pcm_float' }, issue: { code: 'device_busy' } };
  assert.deepEqual(summarizeOutput(fallback), { mode: '共享', shortFormat: '48k／32f', issue: '回退', bitPerfect: false });
  assert.equal(summarizeOutput({ ...ready, issue: { code: 'format_fallback' } }).issue, '降級');
  assert.equal(summarizeOutput({ ...ready, issue: { code: 'config_write_failed' } }).issue, '未儲存');
  assert.match(formatDetails(format), /96000 Hz.*有效 24／容器 32/);
});
