export function propertyRuns(fast = 64) {
  const seed = Number(process.env.RUSTX_FC_SEED ?? 757);
  const numRuns = fast * Number(process.env.RUSTX_FC_SCALE ?? 1);
  if (!Number.isSafeInteger(seed) || !Number.isSafeInteger(numRuns) || numRuns < 1) {
    throw new Error('Invalid RUSTX_FC_SEED or RUSTX_FC_SCALE');
  }
  return { seed, numRuns };
}
