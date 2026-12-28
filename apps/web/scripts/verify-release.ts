import { readFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { validateIndex, verifyPatch, xp4ImageMode } from '../src/patch/catalog.ts';
const path = process.argv[2],
  index = validateIndex(JSON.parse(await readFile(path, 'utf8')));
let patches = 0;
for (const entry of index.firmwares) {
  const patch = index.patches[entry.sha256];
  // Entries without a patch start from the SD card files alone.
  if (patch === undefined) continue;
  await verifyPatch(
    index,
    entry,
    new Uint8Array(await readFile(join(dirname(path), patch))),
    entry.image_mode === xp4ImageMode ? 'rescue' : 'boot',
  );
  patches++;
}
console.log(`Release index and ${patches} patch(es) verified: ${index.release}`);
