/**
 * A set of UIDs held as sorted, non-adjacent closed ranges. UIDs in a folder
 * are mostly contiguous, so this stays small, and it serializes directly to
 * an IMAP sequence set ("1:5,7").
 */
export class UidSet {
  private ranges: Array<[number, number]>;

  private constructor(ranges: Array<[number, number]>) {
    this.ranges = ranges;
  }

  static empty(): UidSet {
    return new UidSet([]);
  }

  static from(values: Iterable<number>): UidSet {
    const set = UidSet.empty();
    for (const v of [...values].sort((a, b) => a - b)) {
      set.add(v);
    }
    return set;
  }

  static parse(text: string): UidSet {
    if (text === '') {
      return UidSet.empty();
    }
    if (!/^\d+(:\d+)?(,\d+(:\d+)?)*$/.test(text)) {
      throw new Error('invalid uid set');
    }
    const set = UidSet.empty();
    for (const piece of text.split(',')) {
      const [a, b] = piece.split(':');
      const lo = Number(a);
      const hi = b === undefined ? lo : Number(b);
      if (lo < 1 || hi < lo) {
        throw new Error('invalid uid set');
      }
      set.addRange(lo, hi);
    }
    return set;
  }

  get size(): number {
    let total = 0;
    for (const [lo, hi] of this.ranges) {
      total += hi - lo + 1;
    }
    return total;
  }

  get max(): number {
    return this.ranges[this.ranges.length - 1]?.[1] ?? 0;
  }

  /** Index of the first range whose start is greater than `uid`. */
  private upperIndex(uid: number): number {
    let lo = 0;
    let hi = this.ranges.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if ((this.ranges[mid]?.[0] ?? 0) > uid) {
        hi = mid;
      } else {
        lo = mid + 1;
      }
    }
    return lo;
  }

  has(uid: number): boolean {
    const prev = this.ranges[this.upperIndex(uid) - 1];
    return prev !== undefined && prev[1] >= uid;
  }

  add(uid: number): void {
    this.addRange(uid, uid);
  }

  private addRange(lo: number, hi: number): void {
    let start = lo;
    let end = hi;
    let first = this.upperIndex(lo) - 1;
    if (first < 0 || (this.ranges[first]?.[1] ?? 0) < lo - 1) {
      first += 1;
    }
    let last = first;
    while (last < this.ranges.length && (this.ranges[last]?.[0] ?? 0) <= hi + 1) {
      const r = this.ranges[last];
      if (r) {
        start = Math.min(start, r[0]);
        end = Math.max(end, r[1]);
      }
      last += 1;
    }
    this.ranges.splice(first, last - first, [start, end]);
  }

  delete(uid: number): void {
    const index = this.upperIndex(uid) - 1;
    const range = this.ranges[index];
    if (!range || range[1] < uid) {
      return;
    }
    const [lo, hi] = range;
    const replacement: Array<[number, number]> = [];
    if (lo < uid) {
      replacement.push([lo, uid - 1]);
    }
    if (uid < hi) {
      replacement.push([uid + 1, hi]);
    }
    this.ranges.splice(index, 1, ...replacement);
  }

  *[Symbol.iterator](): IterableIterator<number> {
    for (const [lo, hi] of this.ranges) {
      for (let n = lo; n <= hi; n++) {
        yield n;
      }
    }
  }

  /** Iterates from the highest UID down. */
  *descending(): IterableIterator<number> {
    for (let i = this.ranges.length - 1; i >= 0; i--) {
      const r = this.ranges[i];
      if (!r) {
        continue;
      }
      for (let n = r[1]; n >= r[0]; n--) {
        yield n;
      }
    }
  }

  toString(): string {
    return this.ranges.map(([lo, hi]) => (lo === hi ? String(lo) : `${lo}:${hi}`)).join(',');
  }
}

/** Compacts numbers into an IMAP sequence set (sorted ascending). */
export function formatUidRanges(values: Iterable<number>): string {
  return UidSet.from(values).toString();
}
