// A QR code (ISO/IEC 18004), drawn here: what it holds, a key, goes through no library. Only what
// an otpauth address needs: bytes, level M (15 % of it may be hidden), versions 1 to 14. Its
// arithmetic is that of Project Nayuki's QR Code generator (nayuki.io, MIT).

/** Correction bytes per block, and blocks, by version. */
const ECC = [0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24];
const BLOCKS = [0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9];
const LAST = ECC.length - 1;

/** Squares of a version that hold data or its correction. */
function room(v: number) {
  let n = (16 * v + 128) * v + 64;
  if (v >= 2) {
    const a = Math.floor(v / 7) + 2;
    n -= (25 * a - 10) * a - 55;
    if (v >= 7) n -= 36;
  }
  return n;
}
const dataBytes = (v: number) => Math.floor(room(v) / 8) - ECC[v] * BLOCKS[v];

/** Multiply in GF(256), as QR codes do. */
function mul(a: number, b: number) {
  let r = 0;
  for (let i = 7; i >= 0; i--) {
    r = (r << 1) ^ ((r >>> 7) * 0x11d);
    r ^= ((b >>> i) & 1) * a;
  }
  return r;
}

/** The correction of one block: Reed-Solomon's remainder. */
function correction(data: number[], degree: number) {
  const gen = new Array<number>(degree).fill(0);
  gen[degree - 1] = 1;
  let root = 1;
  for (let i = 0; i < degree; i++) {
    for (let j = 0; j < degree; j++) gen[j] = mul(gen[j], root) ^ (j + 1 < degree ? gen[j + 1] : 0);
    root = mul(root, 2);
  }
  const rem = new Array<number>(degree).fill(0);
  for (const b of data) {
    const f = b ^ rem.shift()!;
    rem.push(0);
    gen.forEach((g, i) => (rem[i] ^= mul(g, f)));
  }
  return rem;
}

const MASKS: ((x: number, y: number) => boolean)[] = [
  (x, y) => (x + y) % 2 === 0,
  (_, y) => y % 2 === 0,
  (x) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
];

/** How hard a drawing is to read: long runs, 2 by 2 squares, look-alikes of the corners, too dark or light. */
function penalty(m: boolean[][]) {
  const size = m.length;
  let p = 0;
  let dark = 0;
  const lines = [m, m.map((_, x) => m.map((row) => row[x]))];
  for (const way of lines) {
    for (const line of way) {
      for (let i = 0, run = 1; i < size; i++) {
        if (i + 1 < size && line[i + 1] === line[i]) run++;
        else {
          if (run >= 5) p += run - 2;
          run = 1;
        }
      }
      const s = line.map((d) => (d ? "1" : "0")).join("");
      for (const f of ["10111010000", "00001011101"]) for (let i = s.indexOf(f); i >= 0; i = s.indexOf(f, i + 1)) p += 40;
    }
  }
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      if (m[y][x]) dark++;
      if (y && x && m[y][x] === m[y - 1][x] && m[y][x] === m[y][x - 1] && m[y][x] === m[y - 1][x - 1]) p += 3;
    }
  }
  return p + 10 * Math.floor(Math.abs((dark * 20) / (size * size) - 10));
}

/** The squares of a QR code, row by row, dark ones true; null past 362 bytes of text. */
export function qr(text: string): boolean[][] | null {
  const bytes = [...new TextEncoder().encode(text)];
  const lengthBits = (v: number) => (v < 10 ? 8 : 16);
  let v = 1;
  while (v <= LAST && 4 + lengthBits(v) + bytes.length * 8 > dataBytes(v) * 8) v++;
  if (v > LAST) return null;
  const size = v * 4 + 17;

  // the text in bits: bytes, their number, then them; ended and padded
  const bits: number[] = [];
  const put = (value: number, n: number) => {
    for (let i = n - 1; i >= 0; i--) bits.push((value >>> i) & 1);
  };
  put(4, 4);
  put(bytes.length, lengthBits(v));
  bytes.forEach((b) => put(b, 8));
  const capacity = dataBytes(v) * 8;
  put(0, Math.min(4, capacity - bits.length));
  put(0, (8 - (bits.length % 8)) % 8);
  for (let pad = 0xec; bits.length < capacity; pad ^= 0xec ^ 0x11) put(pad, 8);
  const data = Array.from({ length: bits.length / 8 }, (_, i) => bits.slice(i * 8, i * 8 + 8).reduce((a, b) => (a << 1) | b, 0));

  // in blocks, each with its correction, then interleaved
  const all = Math.floor(room(v) / 8);
  const n = BLOCKS[v];
  const short = n - (all % n);
  const shortLen = Math.floor(all / n);
  const blocks: number[][] = [];
  for (let i = 0, k = 0; i < n; i++) {
    const d = data.slice(k, k + shortLen - ECC[v] + (i < short ? 0 : 1));
    k += d.length;
    const ecc = correction(d, ECC[v]);
    if (i < short) d.push(-1);
    blocks.push([...d, ...ecc]);
  }
  const words: number[] = [];
  for (let i = 0; i < blocks[0].length; i++) for (const b of blocks) if (b[i] >= 0) words.push(b[i]);

  // the fixed parts: the corners, the dotted lines, the small squares, room for the format
  const m = Array.from({ length: size }, () => new Array<boolean>(size).fill(false));
  const fixed = Array.from({ length: size }, () => new Array<boolean>(size).fill(false));
  const set = (x: number, y: number, dark: boolean) => {
    m[y][x] = dark;
    fixed[y][x] = true;
  };
  for (let i = 0; i < size; i++) {
    set(6, i, i % 2 === 0);
    set(i, 6, i % 2 === 0);
  }
  for (const [cx, cy] of [[3, 3], [size - 4, 3], [3, size - 4]]) {
    for (let dy = -4; dy <= 4; dy++) {
      for (let dx = -4; dx <= 4; dx++) {
        const d = Math.max(Math.abs(dx), Math.abs(dy));
        const [x, y] = [cx + dx, cy + dy];
        if (x >= 0 && x < size && y >= 0 && y < size) set(x, y, d !== 2 && d !== 4);
      }
    }
  }
  const at: number[] = [];
  if (v >= 2) {
    const a = Math.floor(v / 7) + 2;
    const step = Math.floor((v * 8 + a * 3 + 5) / (a * 4 - 4)) * 2;
    at.push(6);
    for (let p = size - 7; at.length < a; p -= step) at.splice(1, 0, p);
  }
  at.forEach((x, i) =>
    at.forEach((y, j) => {
      if ((i === 0 && j === 0) || (i === 0 && j === at.length - 1) || (i === at.length - 1 && j === 0)) return;
      for (let dy = -2; dy <= 2; dy++) for (let dx = -2; dx <= 2; dx++) set(x + dx, y + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
    }),
  );
  const format = (mask: number) => {
    let rem = mask;
    for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537);
    const f = ((mask << 10) | rem) ^ 0x5412;
    const bit = (i: number) => ((f >>> i) & 1) === 1;
    for (let i = 0; i <= 5; i++) set(8, i, bit(i));
    set(8, 7, bit(6));
    set(8, 8, bit(7));
    set(7, 8, bit(8));
    for (let i = 9; i < 15; i++) set(14 - i, 8, bit(i));
    for (let i = 0; i < 8; i++) set(size - 1 - i, 8, bit(i));
    for (let i = 8; i < 15; i++) set(8, size - 15 + i, bit(i));
    set(8, size - 8, true);
  };
  format(0);
  if (v >= 7) {
    let rem = v;
    for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25);
    const f = (v << 12) | rem;
    for (let i = 0; i < 18; i++) {
      const [a, b] = [size - 11 + (i % 3), Math.floor(i / 3)];
      set(a, b, ((f >>> i) & 1) === 1);
      set(b, a, ((f >>> i) & 1) === 1);
    }
  }

  // the data, two columns at a time, up then down
  let i = 0;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let k = 0; k < size; k++) {
      for (let j = 0; j < 2; j++) {
        const x = right - j;
        const y = ((right + 1) & 2) === 0 ? size - 1 - k : k;
        if (!fixed[y][x] && i < words.length * 8) {
          m[y][x] = ((words[i >>> 3] >>> (7 - (i & 7))) & 1) === 1;
          i++;
        }
      }
    }
  }

  // of the eight masks, the one easiest to read
  let best: boolean[][] = m;
  let least = Infinity;
  MASKS.forEach((mask, k) => {
    format(k);
    const tried = m.map((row, y) => row.map((dark, x) => (fixed[y][x] ? dark : dark !== mask(x, y))));
    const p = penalty(tried);
    if (p < least) {
      least = p;
      best = tried;
    }
  });
  return best;
}
