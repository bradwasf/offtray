export const cx = (...parts: (string | false | null | undefined | 0)[]): string =>
  parts.filter(Boolean).join(' ');
