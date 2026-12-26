// 外觀主題（設計方向分支）：外觀 × 明暗，存在設定 ui_look／ui_scheme。
export type Look = 'liner' | 'cover' | 'studio';
export type Scheme = 'dark' | 'light' | 'system';
export const LOOKS: [Look, string][] = [['liner', '封底曲目'], ['cover', '封面沉浸'], ['studio', '錄音室器材']];
export const SCHEMES: [Scheme, string][] = [['system', '跟系統'], ['dark', '深色'], ['light', '淺色']];

export const parseLook = (v: string | null | undefined): Look => (v === 'cover' || v === 'studio' ? v : 'liner');
export const parseScheme = (v: string | null | undefined): Scheme => (v === 'dark' || v === 'light' ? v : 'system');

export function applyLook(look: Look, scheme: Scheme) {
  const el = document.documentElement;
  const dark = scheme === 'system' ? !window.matchMedia?.('(prefers-color-scheme: light)').matches : scheme === 'dark';
  el.dataset.look = look;
  el.dataset.scheme = dark ? 'dark' : 'light';
}

/** 封面的代表色（取亮度與彩度都夠的像素平均），給「封面沉浸」的背景與強調色。 */
export async function coverColor(url: string): Promise<[number, number, number] | null> {
  const img = new Image();
  img.src = url;
  try { await img.decode(); } catch { return null; }
  const c = document.createElement('canvas');
  c.width = 16; c.height = 16;
  const ctx = c.getContext('2d');
  if (!ctx) return null;
  ctx.drawImage(img, 0, 0, 16, 16);
  let data: Uint8ClampedArray;
  try { data = ctx.getImageData(0, 0, 16, 16).data; } catch { return null; }
  let r = 0, g = 0, b = 0, n = 0;
  for (let i = 0; i < data.length; i += 4) {
    const [R, G, B] = [data[i], data[i + 1], data[i + 2]];
    const mx = Math.max(R, G, B), mn = Math.min(R, G, B);
    if (mx < 40 || mx - mn < 24) continue;
    r += R; g += G; b += B; n++;
  }
  if (!n) return null;
  return [Math.round(r / n), Math.round(g / n), Math.round(b / n)];
}

/** 把代表色調成深色、淺色背景上都看得清楚的強調色。 */
export function accentFrom([r, g, b]: [number, number, number], light: number): [number, number, number] {
  const R = r / 255, G = g / 255, B = b / 255;
  const mx = Math.max(R, G, B), mn = Math.min(R, G, B), d = mx - mn;
  let h = 0;
  if (d) h = mx === R ? ((G - B) / d) % 6 : mx === G ? (B - R) / d + 2 : (R - G) / d + 4;
  h = (h * 60 + 360) % 360;
  const s = 0.72, l = light;
  const k = (n: number) => (n + h / 30) % 12;
  const a = s * Math.min(l, 1 - l);
  const f = (n: number) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
  return [Math.round(f(0) * 255), Math.round(f(8) * 255), Math.round(f(4) * 255)];
}
