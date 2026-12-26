import type { ScheduleAction, ScheduleTrigger } from '../types.ts';

/** 鬧鐘漸增到的預設音量（排程編輯器、說明文字與執行時都用這個）。 */
export const ALARM_VOLUME = 0.6;

const WEEK = ['日', '一', '二', '三', '四', '五', '六'];

/** 觸發條件的一句話說明（P3-4）。 */
export function describeTrigger(t: ScheduleTrigger): string {
  switch (t.kind) {
    case 'once': return `${t.at.replace('T', ' ')} 一次`;
    case 'daily': return `每天 ${t.time}`;
    case 'weekly': return `每週${[...t.days].sort((a, b) => a - b).map((d) => WEEK[d] ?? '?').join('、')} ${t.time}`;
    case 'monthly': return `每月 ${t.day} 日 ${t.time}${t.day > 28 ? '（沒有這天的月份在月底）' : ''}`;
    case 'yearly': return `每年 ${t.month} 月 ${t.day} 日 ${t.time}`;
    case 'interval': return `每 ${t.minutes} 分鐘${t.from || t.to ? `（${t.from || '00:00'}–${t.to || '24:00'}）` : ''}`;
  }
}

export function describeAction(a: ScheduleAction, playlistName: (id: number) => string = (id) => `歌單 ${id}`): string {
  switch (a.kind) {
    case 'next': return '下一首';
    case 'pause': return '暫停';
    case 'resume': return '繼續播放';
    case 'playPlaylist': return `播放「${playlistName(a.playlistId)}」${a.shuffle ? '（隨機）' : ''}${a.alarm ? `，音量從 10% 在 ${a.rampSeconds ?? 60} 秒內漸增到 ${Math.round((a.volume ?? ALARM_VOLUME) * 100)}%` : ''}`;
    case 'playSong': return `播放一首歌${a.alarm ? '（漸增音量）' : ''}`;
    case 'volume': return `音量調到 ${Math.round(a.volume * 100)}%${a.fadeSeconds ? `（${a.fadeSeconds} 秒漸變）` : ''}`;
    case 'recordStart': return '開始錄目前的電台';
    case 'recordStop': return '停止錄音';
    case 'sleep': return '讓電腦睡眠';
    case 'hibernate': return '讓電腦休眠';
    case 'shutdown': return '關機（先倒數 60 秒，可以取消）';
    case 'quit': return '關閉程式';
  }
}

/** 漸變音量的每一步（每 250 ms 一步）。回傳包含終點的音量序列。 */
export function rampSteps(from: number, to: number, seconds: number): number[] {
  const n = Math.max(1, Math.round((seconds * 1000) / 250));
  return Array.from({ length: n }, (_, i) => Math.round((from + ((to - from) * (i + 1)) / n) * 100) / 100);
}
