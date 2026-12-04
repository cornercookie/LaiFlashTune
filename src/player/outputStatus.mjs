export const modeLabel = { wasapi_shared: '共享', wasapi_exclusive: '獨佔', asio: 'ASIO' };

export const initialOutput = {
  requestedMode: 'wasapi_shared', requestedDeviceId: null,
  activeMode: null, activeDeviceId: null, activeDeviceLabel: null,
  state: 'idle', sourceFormat: null, activeFormat: null,
  bitPerfect: false, bitPerfectReason: null, issue: null, revision: 0,
};

export function latestOutput(current, next) {
  return next.revision >= current.revision ? next : current;
}

export function summarizeOutput(output, pending = false) {
  const switching = pending || output.state === 'switching';
  const mode = switching ? '切換中'
    : output.state === 'standby' ? `${modeLabel[output.requestedMode]}・待播`
    : output.state === 'unavailable' ? '無輸出'
    : output.state === 'idle' ? modeLabel[output.requestedMode]
    : modeLabel[output.activeMode ?? output.requestedMode];
  const active = !switching && (output.state === 'ready' || output.state === 'fallback');
  const format = active && output.activeFormat;
  const bits = format && (format.validBits ?? format.containerBits);
  const shortFormat = format && bits
    ? `${format.sampleRateHz / 1000}k／${bits}${format.sampleType === 'pcm_float' ? 'f' : 'bit'}` : '';
  const issue = output.state === 'fallback' ? '回退' : !output.issue ? ''
    : output.issue.code === 'format_fallback' ? '降級'
    : output.issue.code === 'config_write_failed' ? '未儲存' : '錯誤';
  return { mode, shortFormat, issue, bitPerfect: active && output.bitPerfect };
}

export function formatDetails(format) {
  if (!format) return '—';
  const bits = format.validBits ?? '未知';
  const container = format.containerBits ?? '未知';
  return `${format.sampleRateHz} Hz，${format.channels} 聲道，${format.sampleType === 'pcm_float' ? '浮點' : '整數'}，有效 ${bits}／容器 ${container} 位元`;
}
