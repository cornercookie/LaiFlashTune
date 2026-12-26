// 外觀：封底曲目的深色與淺色，存在 localStorage（sl-scheme）。
export type Scheme = 'dark' | 'light' | 'system';
export const SCHEMES: [Scheme, string][] = [['system', '跟系統'], ['dark', '深色'], ['light', '淺色']];

export const parseScheme = (v: string | null | undefined): Scheme => (v === 'dark' || v === 'light' ? v : 'system');

export function applyScheme(scheme: Scheme) {
  const dark = scheme === 'system' ? !window.matchMedia?.('(prefers-color-scheme: light)').matches : scheme === 'dark';
  document.documentElement.dataset.scheme = dark ? 'dark' : 'light';
}
