import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { deflateSync } from 'node:zlib';
import { describe, expect, it } from 'vitest';
import { REPO_ROOT } from '../src/data/repo';
import { type Image, PngError, decodePng, encodePng, resizeToWidth } from '../src/images/png';

function gradient(width: number, height: number, channels: Image['channels']): Image {
  const data = new Uint8Array(width * height * channels);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      for (let c = 0; c < channels; c++) {
        data[(y * width + x) * channels + c] = (x * 37 + y * 11 + c * 53) & 0xff;
      }
    }
  }
  return { width, height, channels, data };
}

describe('png', () => {
  it('round-trips every supported channel layout exactly', () => {
    for (const channels of [1, 2, 3, 4] as const) {
      const image = gradient(23, 17, channels);
      const decoded = decodePng(encodePng(image));
      expect(decoded.width).toBe(23);
      expect(decoded.height).toBe(17);
      expect(decoded.channels).toBe(channels);
      expect(Buffer.from(decoded.data).equals(Buffer.from(image.data))).toBe(true);
    }
  });

  it('decodes a real documentation screenshot', () => {
    const file = readFileSync(join(REPO_ROOT, 'docs/assets/screenshots/inbox-dark.png'));
    const image = decodePng(file);
    expect(image.width).toBe(file.readUInt32BE(16));
    expect(image.height).toBe(file.readUInt32BE(20));
    expect(image.data.length).toBe(image.width * image.height * image.channels);
  });

  it('averages the covered area, in linear light for colour', () => {
    // Black and white halves average to mid-grey in linear light (sRGB 188), not 128.
    const image: Image = {
      width: 2,
      height: 1,
      channels: 4,
      data: Uint8Array.from([0, 0, 0, 255, 255, 255, 255, 255]),
    };
    const out = resizeToWidth(image, 1);
    expect([...out.data]).toEqual([188, 188, 188, 255]);
  });

  it('keeps a flat colour flat at fractional scales and keeps the aspect ratio', () => {
    const data = new Uint8Array(30 * 20 * 3).fill(0);
    for (let i = 0; i < data.length; i += 3) data.set([40, 120, 200], i);
    const out = resizeToWidth({ width: 30, height: 20, channels: 3, data }, 7);
    expect(out.width).toBe(7);
    expect(out.height).toBe(5);
    for (let i = 0; i < out.data.length; i += 3)
      expect([...out.data.subarray(i, i + 3)]).toEqual([40, 120, 200]);
  });

  it('refuses to upscale', () => {
    expect(() => resizeToWidth(gradient(4, 4, 3), 8)).toThrow(PngError);
  });

  it('rejects files it does not support instead of guessing', () => {
    expect(() => decodePng(new Uint8Array([1, 2, 3]))).toThrow(/not a PNG/);
    const png = Buffer.from(encodePng(gradient(4, 4, 3)));
    const interlaced = Buffer.from(png);
    interlaced[28] = 1; // IHDR interlace byte (CRC is not checked)
    expect(() => decodePng(interlaced)).toThrow(/interlaced/);
    const sixteenBit = Buffer.from(png);
    sixteenBit[24] = 16;
    expect(() => decodePng(sixteenBit)).toThrow(/unsupported PNG format/);
  });

  it('rejects image data of the wrong size', () => {
    const png = Buffer.from(encodePng(gradient(4, 4, 3)));
    // Replace the IDAT payload with a too-short one.
    const idat = deflateSync(Buffer.alloc(5));
    const header = png.subarray(0, 33);
    const chunk = Buffer.alloc(12 + idat.length);
    chunk.writeUInt32BE(idat.length, 0);
    chunk.write('IDAT', 4, 'latin1');
    idat.copy(chunk, 8);
    const iend = png.subarray(png.length - 12);
    expect(() => decodePng(Buffer.concat([header, chunk, iend]))).toThrow(PngError);
  });
});
