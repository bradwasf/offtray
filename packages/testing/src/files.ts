/**
 * Small, valid, synthetic attachment files. Everything is generated from the
 * inputs alone (no clock, no randomness unless a seeded `Random` is passed),
 * so the same call always returns the same bytes.
 */
import { constants, crc32, deflateSync } from 'node:zlib';
import { formatIcsDate } from './time';

/* ---------------------------------------------------------------------- PDF */

export interface PdfSpec {
  title: string;
  lines: string[];
  /** Optional accent colour for the header bar, RGB 0..1. */
  accent?: [number, number, number];
}

function pdfText(s: string): string {
  // Built-in Type1 fonts use a Latin encoding: keep printable ASCII only.
  const ascii = s.replace(/[^\x20-\x7e]/g, '?');
  return ascii.replace(/[\\()]/g, (c) => `\\${c}`);
}

/** A real, minimal one-page PDF 1.4 with a title bar and lines of text (Helvetica). */
export function makePdf(spec: PdfSpec): Uint8Array {
  const [r, g, b] = spec.accent ?? [0.22, 0.31, 0.52];
  const body: string[] = [];
  body.push(`${r.toFixed(3)} ${g.toFixed(3)} ${b.toFixed(3)} rg 0 772 595 70 re f`);
  body.push(`BT /F2 20 Tf 1 1 1 rg 48 798 Td (${pdfText(spec.title)}) Tj ET`);
  body.push('BT /F1 11 Tf 0.15 0.15 0.18 rg 48 735 Td 16 TL');
  for (const line of spec.lines.slice(0, 40)) body.push(`(${pdfText(line)}) Tj T*`);
  body.push('ET');
  const content = body.join('\n');

  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>',
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>',
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>',
    `<< /Length ${content.length} >>\nstream\n${content}\nendstream`,
    `<< /Title (${pdfText(spec.title)}) /Producer (synthetic test fixture) >>`,
  ];
  let out = '%PDF-1.4\n%\xe2\xe3\xcf\xd3\n';
  const offsets: number[] = [];
  objects.forEach((obj, i) => {
    offsets.push(out.length);
    out += `${i + 1} 0 obj\n${obj}\nendobj\n`;
  });
  const xrefAt = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const off of offsets) out += `${String(off).padStart(10, '0')} 00000 n \n`;
  out += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R /Info ${objects.length} 0 R >>\n`;
  out += `startxref\n${xrefAt}\n%%EOF\n`;
  return new Uint8Array(Buffer.from(out, 'latin1'));
}

/* ---------------------------------------------------------------------- PNG */

export type PixelFn = (x: number, y: number) => [number, number, number];

function pngChunk(type: string, data: Uint8Array): Buffer {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const typeAndData = Buffer.concat([Buffer.from(type, 'latin1'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(typeAndData) >>> 0);
  return Buffer.concat([len, typeAndData, crc]);
}

/**
 * A real 8-bit RGB PNG whose pixels come from `pixel(x, y)`.
 *
 * The bytes must be identical on every platform, because the fixture packs
 * are committed and checked against the generator. zlib's default strategy
 * is not: its match finder differs between CPU architectures in Node's
 * bundled zlib. So each row uses the Sub filter (flat areas and gradients
 * become runs) and the stream is compressed with `Z_RLE`, which only encodes
 * runs and Huffman codes and never consults the match finder.
 */
export function makePng(width: number, height: number, pixel: PixelFn): Uint8Array {
  const raw = Buffer.alloc((width * 3 + 1) * height);
  let o = 0;
  for (let y = 0; y < height; y++) {
    raw[o++] = 1; // filter: Sub
    let left: [number, number, number] = [0, 0, 0];
    for (let x = 0; x < width; x++) {
      const [r, g, b] = pixel(x, y);
      raw[o++] = (r - left[0]) & 0xff;
      raw[o++] = (g - left[1]) & 0xff;
      raw[o++] = (b - left[2]) & 0xff;
      left = [r & 0xff, g & 0xff, b & 0xff];
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // colour type RGB
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  return new Uint8Array(
    Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      pngChunk('IHDR', ihdr),
      pngChunk('IDAT', deflateSync(raw, { level: 9, strategy: constants.Z_RLE })),
      pngChunk('IEND', new Uint8Array(0)),
    ]),
  );
}

const lerp = (a: number, b: number, t: number) => Math.round(a + (b - a) * t);

/** A soft landscape-like gradient (sky, hills, water), pleasant as a photo placeholder. */
export function makeLandscapePng(width = 240, height = 160, hue = 0): Uint8Array {
  return makePng(width, height, (x, y) => {
    const t = y / height;
    const hill = height * (0.55 + 0.08 * Math.sin((x / width) * Math.PI * 2 + hue));
    if (y < hill) {
      return [lerp(250, 160 + hue * 10, t * 1.6), lerp(214, 196, t), lerp(170, 228, t * 1.4)];
    }
    if (y < hill + height * 0.12) return [lerp(92, 60, t), lerp(128, 98, t), lerp(96, 74, t)];
    const wave = Math.sin(x / 6 + y / 3) * 6;
    return [lerp(70, 40, t) + wave, lerp(118, 90, t) + wave, lerp(150, 126, t) + wave];
  });
}

/** A simple bar chart image. */
export function makeChartPng(values: number[], width = 320, height = 180): Uint8Array {
  const max = Math.max(1, ...values);
  const barW = Math.floor((width - 40) / Math.max(1, values.length));
  return makePng(width, height, (x, y) => {
    if (y === height - 20 || x === 20) return [120, 124, 136];
    const i = Math.floor((x - 24) / barW);
    if (x > 24 && i >= 0 && i < values.length && (x - 24) % barW < barW - 6) {
      const h = Math.round(((values[i] ?? 0) / max) * (height - 40));
      if (y < height - 20 && y >= height - 20 - h) return [76, 110, 200];
    }
    return [250, 250, 252];
  });
}

/** A small monogram/logo tile used as an inline CID image. */
export function makeLogoPng(size = 64, rgb: [number, number, number] = [46, 84, 120]): Uint8Array {
  return makePng(size, size, (x, y) => {
    const cx = x - size / 2;
    const cy = y - size / 2;
    const d = Math.sqrt(cx * cx + cy * cy);
    if (d < size * 0.42 && d > size * 0.3) return rgb;
    if (Math.abs(cx) < size * 0.08 && Math.abs(cy) < size * 0.25) return rgb;
    return [255, 255, 255];
  });
}

/* ---------------------------------------------------------------------- CSV */

export function makeCsv(rows: ReadonlyArray<ReadonlyArray<string | number>>): Uint8Array {
  const esc = (v: string | number) => {
    const s = String(v);
    return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  return new TextEncoder().encode(rows.map((r) => r.map(esc).join(',')).join('\r\n') + '\r\n');
}

/* ---------------------------------------------------------------------- ZIP */

export interface ZipEntry {
  name: string;
  data: Uint8Array;
}

function dosDateTime(epochMs: number): { time: number; date: number } {
  const d = new Date(epochMs);
  const year = Math.max(1980, d.getUTCFullYear());
  return {
    time: (d.getUTCHours() << 11) | (d.getUTCMinutes() << 5) | Math.floor(d.getUTCSeconds() / 2),
    date: ((year - 1980) << 9) | ((d.getUTCMonth() + 1) << 5) | d.getUTCDate(),
  };
}

/** A valid ZIP archive with uncompressed ("stored") entries. */
export function makeZip(entries: readonly ZipEntry[], modifiedAt: number): Uint8Array {
  const { time, date } = dosDateTime(modifiedAt);
  const locals: Buffer[] = [];
  const centrals: Buffer[] = [];
  let offset = 0;
  for (const entry of entries) {
    const name = Buffer.from(entry.name, 'utf8');
    const crc = crc32(entry.data) >>> 0;
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6); // UTF-8 names
    local.writeUInt16LE(0, 8); // stored
    local.writeUInt16LE(time, 10);
    local.writeUInt16LE(date, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(entry.data.length, 18);
    local.writeUInt32LE(entry.data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    locals.push(local, name, Buffer.from(entry.data));

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(0, 10);
    central.writeUInt16LE(time, 12);
    central.writeUInt16LE(date, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(entry.data.length, 20);
    central.writeUInt32LE(entry.data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt32LE(offset, 42);
    centrals.push(central, name);
    offset += 30 + name.length + entry.data.length;
  }
  const centralSize = centrals.reduce((n, b) => n + b.length, 0);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(centralSize, 12);
  end.writeUInt32LE(offset, 16);
  return new Uint8Array(Buffer.concat([...locals, ...centrals, end]));
}

/* ---------------------------------------------------------------- iCalendar */

export interface IcsEvent {
  uid: string;
  method: 'REQUEST' | 'PUBLISH' | 'CANCEL';
  start: number;
  end: number;
  summary: string;
  location?: string;
  description?: string;
  organizer: { name: string; address: string };
  attendees?: Array<{ name: string; address: string }>;
  /** DTSTAMP; derive from the injected now. */
  stamp: number;
}

function icsEscape(s: string): string {
  return s.replace(/\\/g, '\\\\').replace(/;/g, '\\;').replace(/,/g, '\\,').replace(/\n/g, '\\n');
}

export function makeIcs(ev: IcsEvent): string {
  const lines = [
    'BEGIN:VCALENDAR',
    'VERSION:2.0',
    'PRODID:-//offtray//synthetic fixtures//EN',
    `METHOD:${ev.method}`,
    'BEGIN:VEVENT',
    `UID:${ev.uid}`,
    `DTSTAMP:${formatIcsDate(ev.stamp)}`,
    `DTSTART:${formatIcsDate(ev.start)}`,
    `DTEND:${formatIcsDate(ev.end)}`,
    `SUMMARY:${icsEscape(ev.summary)}`,
  ];
  if (ev.location) lines.push(`LOCATION:${icsEscape(ev.location)}`);
  if (ev.description) lines.push(`DESCRIPTION:${icsEscape(ev.description)}`);
  lines.push(`ORGANIZER;CN=${icsEscape(ev.organizer.name)}:mailto:${ev.organizer.address}`);
  for (const a of ev.attendees ?? []) {
    lines.push(`ATTENDEE;CN=${icsEscape(a.name)};RSVP=TRUE:mailto:${a.address}`);
  }
  lines.push('STATUS:CONFIRMED', 'END:VEVENT', 'END:VCALENDAR');
  return lines.join('\r\n') + '\r\n';
}
