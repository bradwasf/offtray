// A small, dependency-free PNG reader, area-average downscaler and writer,
// used at build time to make responsive variants of the documentation
// screenshots. It accepts what the screenshot script produces (8-bit,
// non-interlaced greyscale, grey+alpha, RGB or RGBA) and rejects anything
// else with an error instead of guessing.
import { crc32, deflateSync, inflateSync } from 'node:zlib';

export interface Image {
  readonly width: number;
  readonly height: number;
  /** 1 (grey), 2 (grey + alpha), 3 (RGB) or 4 (RGBA). */
  readonly channels: 1 | 2 | 3 | 4;
  /** Row-major, `width * height * channels` bytes. */
  readonly data: Uint8Array;
}

const SIGNATURE = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const CHANNELS_BY_COLOR_TYPE: Record<number, Image['channels'] | undefined> = {
  0: 1,
  4: 2,
  2: 3,
  6: 4,
};
const COLOR_TYPE_BY_CHANNELS = { 1: 0, 2: 4, 3: 2, 4: 6 } as const;
/** Refuse absurd dimensions before allocating (a bad file must not exhaust memory). */
const MAX_PIXELS = 40_000_000;

export class PngError extends Error {
  override name = 'PngError';
}

export function decodePng(file: Uint8Array): Image {
  if (file.length < SIGNATURE.length || SIGNATURE.some((b, i) => file[i] !== b)) {
    throw new PngError('not a PNG file');
  }
  const view = new DataView(file.buffer, file.byteOffset, file.byteLength);
  let offset = SIGNATURE.length;
  let header: { width: number; height: number; channels: Image['channels'] } | undefined;
  const idat: Uint8Array[] = [];
  let ended = false;
  while (offset + 12 <= file.length && !ended) {
    const length = view.getUint32(offset);
    const type = String.fromCharCode(...file.subarray(offset + 4, offset + 8));
    const start = offset + 8;
    const end = start + length;
    if (end + 4 > file.length) throw new PngError(`truncated ${type} chunk`);
    const body = file.subarray(start, end);
    if (type === 'IHDR') {
      if (length !== 13) throw new PngError('bad IHDR length');
      const width = view.getUint32(start);
      const height = view.getUint32(start + 4);
      const bitDepth = body[8];
      const colorType = body[9] ?? -1;
      const interlace = body[12];
      const channels = CHANNELS_BY_COLOR_TYPE[colorType];
      if (bitDepth !== 8 || channels === undefined) {
        throw new PngError(
          `unsupported PNG format (bit depth ${bitDepth}, colour type ${colorType})`,
        );
      }
      if (interlace !== 0) throw new PngError('interlaced PNG is not supported');
      if (width === 0 || height === 0 || width * height > MAX_PIXELS) {
        throw new PngError(`unsupported dimensions ${width}x${height}`);
      }
      header = { width, height, channels };
    } else if (type === 'IDAT') {
      idat.push(body);
    } else if (type === 'IEND') {
      ended = true;
    }
    offset = end + 4;
  }
  if (!header) throw new PngError('missing IHDR');
  if (!ended || idat.length === 0) throw new PngError('missing image data');
  const { width, height, channels } = header;
  const stride = width * channels;
  const raw = inflateSync(Buffer.concat(idat), { maxOutputLength: (stride + 1) * height });
  if (raw.length !== (stride + 1) * height) throw new PngError('image data has the wrong size');

  const out = new Uint8Array(stride * height);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    const src = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    const row = out.subarray(y * stride, (y + 1) * stride);
    const prev = y > 0 ? out.subarray((y - 1) * stride, y * stride) : undefined;
    unfilter(filter ?? -1, src, row, prev, channels);
  }
  return { width, height, channels, data: out };
}

function unfilter(
  filter: number,
  src: Uint8Array,
  row: Uint8Array,
  prev: Uint8Array | undefined,
  bpp: number,
): void {
  const n = src.length;
  for (let i = 0; i < n; i++) {
    const x = src[i] ?? 0;
    const a = i >= bpp ? (row[i - bpp] ?? 0) : 0;
    const b = prev ? (prev[i] ?? 0) : 0;
    const c = prev && i >= bpp ? (prev[i - bpp] ?? 0) : 0;
    switch (filter) {
      case 0:
        row[i] = x;
        break;
      case 1:
        row[i] = (x + a) & 0xff;
        break;
      case 2:
        row[i] = (x + b) & 0xff;
        break;
      case 3:
        row[i] = (x + ((a + b) >> 1)) & 0xff;
        break;
      case 4:
        row[i] = (x + paeth(a, b, c)) & 0xff;
        break;
      default:
        throw new PngError(`bad filter type ${filter}`);
    }
  }
}

function paeth(a: number, b: number, c: number): number {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  if (pb <= pc) return b;
  return c;
}

// sRGB <-> linear light, so averaging does not darken thin text.
const TO_LINEAR = Float32Array.from({ length: 256 }, (_, v) => {
  const s = v / 255;
  return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
});
const LINEAR_STEPS = 4096;
const TO_SRGB = Uint8Array.from({ length: LINEAR_STEPS + 1 }, (_, i) => {
  const l = i / LINEAR_STEPS;
  const s = l <= 0.0031308 ? l * 12.92 : 1.055 * l ** (1 / 2.4) - 0.055;
  return Math.max(0, Math.min(255, Math.round(s * 255)));
});

/**
 * Downscales to `width` (height keeps the aspect ratio) by averaging the
 * exact source area under each target pixel, colour channels in linear light.
 * Upscaling is refused: a responsive variant is never larger than its source.
 */
export function resizeToWidth(image: Image, width: number): Image {
  if (!Number.isInteger(width) || width < 1 || width > image.width) {
    throw new PngError(`cannot resize ${image.width}px wide image to ${width}px`);
  }
  const height = Math.max(1, Math.round((image.height * width) / image.width));
  const { channels } = image;
  const colour = channels === 1 || channels === 2 ? 1 : 3;
  const horizontal = weights(image.width, width);
  const vertical = weights(image.height, height);

  // Horizontal pass into floats (linear light for colour channels).
  const mid = new Float32Array(width * image.height * channels);
  for (let y = 0; y < image.height; y++) {
    const srcRow = y * image.width * channels;
    const dstRow = y * width * channels;
    for (let x = 0; x < width; x++) {
      const w = horizontal[x];
      if (!w) continue;
      for (let ch = 0; ch < channels; ch++) {
        let sum = 0;
        for (let k = 0; k < w.indices.length; k++) {
          const v = image.data[srcRow + (w.indices[k] ?? 0) * channels + ch] ?? 0;
          sum += (ch < colour ? (TO_LINEAR[v] ?? 0) : v / 255) * (w.values[k] ?? 0);
        }
        mid[dstRow + x * channels + ch] = sum;
      }
    }
  }

  // Vertical pass back to bytes.
  const out = new Uint8Array(width * height * channels);
  const rowLength = width * channels;
  for (let y = 0; y < height; y++) {
    const w = vertical[y];
    if (!w) continue;
    for (let i = 0; i < rowLength; i++) {
      let sum = 0;
      for (let k = 0; k < w.indices.length; k++) {
        sum += (mid[(w.indices[k] ?? 0) * rowLength + i] ?? 0) * (w.values[k] ?? 0);
      }
      const clamped = Math.max(0, Math.min(1, sum));
      out[y * rowLength + i] =
        i % channels < colour
          ? (TO_SRGB[Math.round(clamped * LINEAR_STEPS)] ?? 0)
          : Math.round(clamped * 255);
    }
  }
  return { width, height, channels, data: out };
}

interface Weights {
  indices: number[];
  values: number[];
}

/** For each target pixel, the source pixels it covers and their share of its area. */
function weights(from: number, to: number): Weights[] {
  const scale = from / to;
  const result: Weights[] = [];
  for (let t = 0; t < to; t++) {
    const start = t * scale;
    const end = start + scale;
    const indices: number[] = [];
    const values: number[] = [];
    for (let s = Math.floor(start); s < Math.min(from, Math.ceil(end)); s++) {
      const overlap = Math.min(end, s + 1) - Math.max(start, s);
      if (overlap > 1e-9) {
        indices.push(s);
        values.push(overlap / scale);
      }
    }
    result.push({ indices, values });
  }
  return result;
}

/** Encodes with per-row adaptive filtering and maximum deflate compression. */
export function encodePng(image: Image): Uint8Array {
  const { width, height, channels, data } = image;
  if (data.length !== width * height * channels) throw new PngError('pixel buffer size mismatch');
  const stride = width * channels;
  const filtered = new Uint8Array((stride + 1) * height);
  const candidate = new Uint8Array(stride);
  const best = new Uint8Array(stride);
  for (let y = 0; y < height; y++) {
    const row = data.subarray(y * stride, (y + 1) * stride);
    const prev = y > 0 ? data.subarray((y - 1) * stride, y * stride) : undefined;
    let bestFilter = 0;
    let bestScore = Infinity;
    for (let f = 0; f <= 4; f++) {
      let score = 0;
      for (let i = 0; i < stride; i++) {
        const x = row[i] ?? 0;
        const a = i >= channels ? (row[i - channels] ?? 0) : 0;
        const b = prev ? (prev[i] ?? 0) : 0;
        const c = prev && i >= channels ? (prev[i - channels] ?? 0) : 0;
        const predictor =
          f === 0 ? 0 : f === 1 ? a : f === 2 ? b : f === 3 ? (a + b) >> 1 : paeth(a, b, c);
        const v = (x - predictor) & 0xff;
        candidate[i] = v;
        score += v < 128 ? v : 256 - v;
        if (score >= bestScore) break;
      }
      if (score < bestScore) {
        bestScore = score;
        bestFilter = f;
        best.set(candidate);
      }
    }
    filtered[y * (stride + 1)] = bestFilter;
    filtered.set(best, y * (stride + 1) + 1);
  }

  const ihdr = new Uint8Array(13);
  const hv = new DataView(ihdr.buffer);
  hv.setUint32(0, width);
  hv.setUint32(4, height);
  ihdr[8] = 8;
  ihdr[9] = COLOR_TYPE_BY_CHANNELS[channels];
  return Buffer.concat([
    SIGNATURE,
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(filtered, { level: 9, memLevel: 9 })),
    chunk('IEND', new Uint8Array(0)),
  ]);
}

function chunk(type: string, body: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + body.length);
  const view = new DataView(out.buffer);
  view.setUint32(0, body.length);
  for (let i = 0; i < 4; i++) out[4 + i] = type.charCodeAt(i);
  out.set(body, 8);
  view.setUint32(8 + body.length, crc32(out.subarray(4, 8 + body.length)));
  return out;
}
