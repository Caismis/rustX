import type { QuestionSpecification } from './v105.ts';

export function parseRecommendedLabel(label: string) {
  const suffix = /\s*(?:\((?:recommended|推荐)\)|（(?:recommended|推荐)）)\s*$/i;
  return suffix.test(label) ? { label: label.replace(suffix, ''), recommended: true } : { label, recommended: false };
}
export function recommendedIndices(question: QuestionSpecification): number[] {
  const shape = question.answer;
  const candidates = shape.type === 'multi_choice' ? shape.options : shape.type === 'single_choice' ? shape.options.slice(0, 1) : [];
  return candidates.flatMap((option, index) => parseRecommendedLabel(option.label).recommended ? [index] : []);
}
