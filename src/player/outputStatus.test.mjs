import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { mapEngineSnapshot } from '../lib/api.ts';
import { formatDetails, initialOutput, latestOutput, summarizeOutput } from './outputStatus.mjs';

test('snapshot keeps the existing playback identity and the new camelCase status', () => {
  const path = process.env.SONICLEDGER_OUTPUT_TEST_FIXTURE;
  const wire = path ? JSON.parse(readFileSync(path, 'utf8')) : {
    positionMs: 1240, nowToken: 7, nextToken: 10, nextClearEpoch: 2, playSeq: 3, isPlaying: true,
    output: { requestedMode: 'wasapi_exclusive', activeMode: 'wasapi_shared', state: 'fallback', revision: 1 },
  };
  const mapped = mapEngineSnapshot(wire);
  assert.equal(mapped.position_ms, 1240);
  assert.equal(mapped.now_token, 7);
  assert.equal(mapped.next_token, 10);
  assert.equal(mapped.next_clear_epoch, 2);
  assert.equal(mapped.play_seq, 3);
  assert.equal(mapped.is_playing, true);
  assert.equal(mapped.volumeDb, wire.volumeDb);
  assert.equal(mapped.output, wire.output);
  assert.equal(mapped.output.requestedMode, 'wasapi_exclusive');
  assert.equal(mapped.output.activeMode, 'wasapi_shared');
  assert.equal(mapped.output.revision, 1);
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
