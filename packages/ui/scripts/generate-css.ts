import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { formattedTokenCss } from './format';

const target = fileURLToPath(new URL('../src/tokens.css', import.meta.url));
writeFileSync(target, await formattedTokenCss());
console.log(`wrote ${target}`);
