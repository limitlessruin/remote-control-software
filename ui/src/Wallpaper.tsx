/**
 * 每台设备一张专属壁纸：图案由系统类型决定，配色与构图由设备号决定，
 * 同一台设备在任何端看到的都是同一张。
 */
interface Palette {
  base: string;
  mid: string;
  light: string;
  spark: string;
}

const PALETTES: Palette[] = [
  { base: "#1a2bc4", mid: "#4a68ff", light: "#a9bcff", spark: "#ffd21f" },
  { base: "#0a463c", mid: "#16806a", light: "#86e3c1", spark: "#ff8a5c" },
  { base: "#4b1452", mid: "#a02f8a", light: "#ff9cc2", spark: "#ffc94d" },
  { base: "#083a55", mid: "#0f7ca6", light: "#86dcf3", spark: "#ffb23e" },
  { base: "#5c1522", mid: "#c93a32", light: "#ffa384", spark: "#ffe08a" },
  { base: "#2d1b6e", mid: "#6a49ea", light: "#bfacff", spark: "#7cf0c8" },
];

function hash(seed: string): number {
  let h = 2166136261;
  for (let i = 0; i < seed.length; i++) {
    h ^= seed.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  h ^= h >>> 15;
  return h >>> 0;
}

export function paletteFor(seed: string): Palette {
  const h = hash(seed);
  const p = PALETTES[h % PALETTES.length];
  // 一半设备用亮底，减少相邻设备撞色
  return (h >>> 5) % 2 ? { ...p, base: p.mid, mid: p.base } : p;
}

/** 错落层叠的窗口 */
function Windows({ p, v }: { p: Palette; v: number }) {
  const dx = 78 + (v % 4) * 10;
  const dy = 58 + ((v >> 2) % 3) * 12;
  const layers = [
    { body: p.mid, bar: p.light },
    { body: p.light, bar: p.spark },
    { body: p.spark, bar: p.base },
  ];
  return (
    <g transform="rotate(-9 600 220)">
      {layers.map((l, i) => (
        <g key={i} transform={`translate(${380 + i * dx} ${-20 + i * dy})`}>
          <rect width="420" height="290" rx="22" fill={p.base} />
          <rect x="7" y="7" width="406" height="276" rx="16" fill={l.body} />
          <path d="M7 23 a16 16 0 0 1 16 -16 H397 a16 16 0 0 1 16 16 V47 H7 Z" fill={l.bar} />
        </g>
      ))}
    </g>
  );
}

/** 层叠山脊与落日 */
function Ridges({ p, v }: { p: Palette; v: number }) {
  const sun = 520 + (v % 6) * 26;
  return (
    <g>
      <circle cx={sun} cy={150} r={92} fill={p.spark} />
      <path
        d="M250 450 C380 420 430 210 560 230 S720 150 800 96 V450 Z"
        fill={p.light}
      />
      <path
        d="M330 450 C470 430 520 290 640 300 S760 250 800 216 V450 Z"
        fill={p.mid}
      />
      <path d="M470 450 C590 440 650 370 800 344 V450 Z" fill={p.base} />
    </g>
  );
}

/** 同心圆角屏 */
function Screens({ p, v }: { p: Palette; v: number }) {
  return (
    <g transform={`rotate(${12 + (v % 4) * 5} 600 230)`}>
      <rect x="430" y="-60" width="340" height="580" rx="84" fill={p.mid} />
      <rect x="482" y="-4" width="236" height="468" rx="60" fill={p.light} />
      <rect x="532" y="50" width="136" height="360" rx="40" fill={p.base} />
      <circle cx="600" cy="150" r="34" fill={p.spark} />
    </g>
  );
}

export function Wallpaper({
  seed,
  platform,
}: {
  seed: string;
  platform: string;
}) {
  const p = paletteFor(seed);
  const v = hash(seed) >>> 8;
  const os = platform.toLowerCase();
  const Motif =
    os.includes("mac") || os.includes("darwin")
      ? Ridges
      : os.includes("ios") || os.includes("ipad") || os.includes("iphone")
        ? Screens
        : Windows;
  return (
    <svg
      className="wallpaper"
      viewBox="0 0 800 450"
      preserveAspectRatio="xMaxYMid slice"
      aria-hidden="true"
    >
      <rect width="800" height="450" fill={p.base} />
      <Motif p={p} v={v} />
    </svg>
  );
}
