import { describe, expect, it } from 'vitest';
import { buildField, fieldForm, FieldFormError, type FieldForm } from '../src/app/workflows/document/inputField';

const form = (patch: Partial<FieldForm>): FieldForm => ({ ...fieldForm('x', undefined, true), ...patch });
const problem = (value: FieldForm) => { try { buildField(value); } catch (error) { return (error as FieldFormError).problem; } return undefined; };

describe('input field form', () => {
  it('builds a string with max length, options and an optional default', () => {
    expect(buildField(form({ maxLength: '8', options: ['formal', 'casual', 'formal'], required: false, defaultText: 'casual', description: ' Voice ' })))
      .toEqual({ type: 'string', maxLength: 8, enum: ['formal', 'casual'], description: 'Voice', default: 'casual' });
  });

  it('counts code points and preserves loaded schema constraints during edits', () => {
    for (const [text, maxLength] of [['', 0], ['abc', 3], ['中', 1], ['😀', 1], ['e\u0301', 2], ['a'.repeat(65536), 65536], ['a'.repeat(65537), 65537]] as const) {
      const schema = { type: 'string', maxLength, default: text };
      const loaded = fieldForm('x', schema, false);
      expect(buildField(loaded, schema)).toEqual(schema);
      expect(problem({ ...loaded, defaultText: text + 'x' })).toBe('default-too-long');
    }
    expect(buildField(form({ maxLength: String(Number.MAX_SAFE_INTEGER) })).maxLength).toBe(Number.MAX_SAFE_INTEGER);
  });

  it('a required field never carries a default', () => {
    expect(buildField(form({ defaultText: 'ignored' }), { type: 'string', default: 'old' })).toEqual({ type: 'string' });
  });

  it('refuses limits and defaults the native schema would reject', () => {
    for (const maxLength of ['-1', '1.5', '1e3', '9007199254740992']) {
      expect(problem(form({ maxLength }))).toBe('max-length-range');
    }
    expect(problem(form({ required: false, maxLength: '3', defaultText: 'four' }))).toBe('default-too-long');
    expect(problem(form({ required: false, options: ['a'], defaultText: 'b' }))).toBe('default-option');
    expect(problem(form({ type: 'number', required: false, defaultText: '' }))).toBe('default-number');
    expect(problem(form({ type: 'integer', required: false, defaultText: '2.5' }))).toBe('default-integer');
    expect(problem(form({ type: 'array', required: false, defaultJson: '{}' }))).toBe('default-json');
    expect(problem(form({ type: 'object', schemaJson: '{"type":"string"}' }))).toBe('object-schema');
  });

  it('keeps keywords it does not own and round-trips through the form', () => {
    const previous = { type: 'array', items: { type: 'object', properties: {} }, const: [], default: [{}] };
    const read = fieldForm('rows', previous, false);
    expect(read).toMatchObject({ type: 'array', itemType: 'object', required: false, defaultJson: '[\n  {}\n]' });
    expect(buildField(read, previous)).toEqual(previous);
    expect(fieldForm('n', { type: 'null' }, true).type).toBe('raw');
  });
});

it.each([
  { type: 'boolean', enum: [true] },
  { type: 'array', items: { type: 'string' }, enum: [['a']] },
  { type: 'string', enum: [' padded ', 'normal', ''] },
])('preserves enum values during a field round trip and description edit: %j', previous => {
  const form = fieldForm('x', previous, true);
  expect(buildField(form, previous)).toEqual(previous);
  expect(buildField({ ...form, description: 'Edited' }, previous)).toEqual({ ...previous, description: 'Edited' });
});
