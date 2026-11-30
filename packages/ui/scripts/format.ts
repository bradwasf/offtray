import { format } from 'prettier';
import { buildTokenCss } from '../src/tokens';

/** The token stylesheet exactly as it is committed: generated, then formatted with the repo's Prettier config. */
export async function formattedTokenCss(): Promise<string> {
  return format(buildTokenCss(), { parser: 'css', singleQuote: true, printWidth: 100 });
}
