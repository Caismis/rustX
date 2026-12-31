const budgets = {
  A: {fast: 128, full: 512},
  B: {fast: 16, full: 64},
  C: {fast: 4, full: 16},
};

export function propertyRuns(tier: keyof typeof budgets) {
  const seed = Number(process.env.RUSTX_FC_SEED ?? 757);
  const profile = process.env.VERIFICATION_PROFILE === 'full' ? 'full' : 'fast';
  const numRuns = budgets[tier][profile] * Number(process.env.RUSTX_FC_SCALE ?? 1);
  if (!Number.isSafeInteger(seed) || !Number.isSafeInteger(numRuns) || numRuns < 1) {
    throw new Error('Invalid RUSTX_FC_SEED or RUSTX_FC_SCALE');
  }
  return { seed, numRuns };
}
