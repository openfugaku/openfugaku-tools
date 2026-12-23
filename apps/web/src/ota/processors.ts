/** Processor generations and their shared SD boot files. */
export interface SdBootV2Processor {
  name: string;
  rootFiles: readonly string[];
  /** Present once a release publishes the processor's shared stage 2. */
  stage2?: string;
}

const sdBootV2Processors: Readonly<Record<string, SdBootV2Processor>> = {
  'EXR Processor II': {
    name: 'EXR II',
    rootFiles: ['FFBOOT.BIN', 'FFSYS.BIN'],
    stage2: 'FM_EXR2.BIN',
  },
  'X-Processor 5': { name: 'XP5', rootFiles: ['MARBLE_INIT.BIN'] },
};

export function sdBootV2For(processor: string): SdBootV2Processor | undefined {
  return Object.hasOwn(sdBootV2Processors, processor) ? sdBootV2Processors[processor] : undefined;
}

export function sdBootV2RootFiles(processor: string): readonly string[] {
  const boot = sdBootV2For(processor);
  if (!boot) return [];
  return boot.stage2 ? [...boot.rootFiles, boot.stage2] : boot.rootFiles;
}
