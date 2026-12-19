// @vitest-environment node
import { execFileSync } from 'node:child_process';
import { expect, it, vi } from 'vitest';
import { OfficeFonts, selectFonts, systemFonts } from '../host/documents/office-fonts';
import { inspectOoxml } from '../host/documents/ooxml';
import { zip } from './document-fixtures';

const inventory = [
  'Arial\t/usr/share/fonts/Arial.ttf',
  'Microsoft YaHei,微软雅黑\t/usr/share/fonts/msyh.ttf',
  'Noto Sans CJK SC\t/usr/share/fonts/noto.ttc',
  'Arial\t/home/user/.fonts/Arial.ttf',
  'Custom\t/usr/local/share/fonts/custom.otf',
].join('\n');

function inspect(xml: string) {
  const fonts = new OfficeFonts();
  inspectOoxml(zip([
    { name: '[Content_Types].xml', data: '<Types/>' },
    { name: '_rels/.rels', data: '<Relationships><Relationship Id="1" Type="x/officeDocument" Target="word/document.xml"/></Relationships>' },
    { name: 'word/document.xml', data: `<document>${xml}</document>` },
  ]), 'docx', fonts);
  return fonts;
}

it('uses system Arial for Latin text and Liberation Sans when Arial is absent', () => {
  const fonts = inspect('<t>Project</t>');
  expect(selectFonts(fonts, inventory)).toEqual(['/usr/share/fonts/Arial.ttf']);
  expect(selectFonts(fonts, 'Liberation Sans\t/usr/share/fonts/sans.ttf')).toEqual(['/usr/share/fonts/sans.ttf']);
});

it('detects script after XML decoding and honors an explicit CJK family', () => {
  expect(selectFonts(inspect('<t>Project &#x4e2d;</t>'), inventory)).toEqual(['/usr/share/fonts/Arial.ttf', '/usr/share/fonts/msyh.ttf']);
  expect(selectFonts(inspect('<rFonts eastAsia="Noto Sans SC"/><t>中文</t>'), inventory)).toEqual(['/usr/share/fonts/noto.ttc', '/usr/share/fonts/Arial.ttf']);
});

it('matches DrawingML names against system families only and bounds the file count', () => {
  const fonts = inspect('<latin typeface="Custom"/><ea typeface="/tmp/font.ttf"/>');
  expect(selectFonts(fonts, inventory)).toEqual(['/usr/local/share/fonts/custom.otf', '/usr/share/fonts/Arial.ttf']);
  const many = Array.from({ length: 100 }, (_, i) => {
    fonts.add(String(i));
    return `${i}\t/usr/share/fonts/${i}.ttf`;
  });
  fonts.text('中文');
  expect(selectFonts(fonts, [inventory, ...many].join('\n'))).toHaveLength(16);
});

vi.mock('node:child_process', () => ({ execFileSync: vi.fn() }));

it.runIf(process.platform === 'linux')('fails closed when fontconfig is missing or has no system fonts', () => {
  vi.mocked(execFileSync).mockImplementationOnce(() => { throw new Error('ENOENT'); });
  expect(() => systemFonts(new OfficeFonts())).toThrow('converter_unavailable');
  vi.mocked(execFileSync).mockReturnValueOnce('').mockReturnValueOnce('');
  expect(() => systemFonts(new OfficeFonts())).toThrow('converter_unavailable');
});

it('adds a face covering missing glyphs even without an explicit run family', () => {
  const fonts = inspect('<t>Hello नमस्ते दुनिया</t>');
  const listing = ['Arial\t/usr/share/fonts/Arial.ttf\t20-7e', 'Noto Sans Devanagari\t/usr/share/fonts/NotoSansDevanagari-Regular.ttf\t900-97f'].join('\n');
  expect(selectFonts(fonts, listing)).toEqual(['/usr/share/fonts/Arial.ttf', '/usr/share/fonts/NotoSansDevanagari-Regular.ttf']);
});

it('uses the first installed system match for generic sans when the requested families are absent', () => {
  const fonts = inspect('<rFonts ascii="Calibri"/><t>English</t>');
  const file = '/usr/share/fonts/NotoSans.ttf';
  const listing = `Noto Sans\t${file}\nUser Font\t/home/me/font.ttf`;
  expect(selectFonts(fonts, listing, () => ['/home/me/font.ttf', file])).toEqual([file]);
});

it('recognizes singleton code points and ranges across distinct Fontconfig faces', () => {
  const fonts = inspect('<t>★☂</t>');
  const file = '/usr/share/fonts/Symbols.ttf';
  const other = '/usr/share/fonts/other.ttf';
  const listing = `Symbols\t${file}\t2600-2603\nOther\t${other}\t2605`;
  expect(selectFonts(fonts, listing)).toEqual([file, other]);
});
