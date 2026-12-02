import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, waitFor } from '@testing-library/react';
import { MarkdownText } from '../src/presentation/markdown/MarkdownText';
import { AssistantMarkdown } from '../src/presentation/markdown/AssistantMarkdown';
import { DocumentImage, DocumentResources } from '../src/presentation/markdown/DocumentResources';
import { contentRenderers } from '../src/presentation/markdown/vendor/playground/a2ui/catalog/renderers/content';
import { dataRenderers } from '../src/presentation/markdown/vendor/playground/a2ui/catalog/renderers/data';
import { domainRenderers } from '../src/presentation/markdown/vendor/playground/a2ui/catalog/renderers/domain';
import { cossStandard } from '../src/presentation/markdown/vendor/playground/design-systems/coss';

beforeEach(() => {
  // Base UI avatar images stay unmounted until their loader reports success;
  // this records only the src the renderer offered, without a network request.
  vi.stubGlobal('Image', class {
    complete = true;
    naturalWidth = 1;
    onload = () => {};
    onerror = () => {};
    src = '';
    referrerPolicy = '';
    crossOrigin: string | null = null;
    sizes = '';
    srcset = '';
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const remote = 'https://images.example.invalid/remote.png';
const denied = [
  '/private.png',
  'private.png',
  './private.png',
  '../private.png',
  '//images.example.invalid/protocol-relative.png',
  'file:///etc/passwd',
  'data:image/png;base64,aGk=',
  'javascript:void(0)',
  'http://images.example.invalid/plain.png',
];
const srcs = (container: HTMLElement) => [...container.querySelectorAll('img')].map(image => image.getAttribute('src'));

describe('Markdown image sources', () => {
  it('loads only explicit HTTPS images and leaves every other source as inert alt text', () => {
    const text = [`![remote](${remote})`, ...denied.map((url, index) => `![denied ${index}](${url})`)].join('\n\n');
    const { container } = render(<MarkdownText text={text} />);
    expect(srcs(container)).toEqual([remote]);
    for (let index = 0; index < denied.length; index++) expect(container.textContent).toContain(`denied ${index}`);
  });

  it('leaves a relative document image to its owner supplied workspace mapper', () => {
    const image = vi.fn((url: string, alt: string) => <span data-owner-image={url}>{alt}</span>);
    const { container } = render(
      <DocumentResources.Provider value={{ image, link: () => undefined }}>
        <DocumentImage url="images/team.png" alt="Team" />
      </DocumentResources.Provider>,
    );
    expect(image).toHaveBeenCalledWith('images/team.png', 'Team');
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('[data-owner-image]')?.getAttribute('data-owner-image')).toBe('images/team.png');
  });
});

describe('A2UI image sources', () => {
  it('renders only explicit HTTPS ImageGallery images', () => {
    const Gallery = contentRenderers.ImageGallery;
    const { container } = render(
      <Gallery props={{ images: [{ url: remote, caption: 'Remote' }, ...denied.map((url, index) => ({ url, caption: `Denied ${index}` }))], columns: 3 }} />,
    );
    expect(srcs(container)).toEqual([remote]);
    expect(container.textContent).toContain('Remote');
    expect(container.textContent).not.toContain('Denied');
  });

  it('never gives an Avatar a non-HTTPS image source', () => {
    const Avatar = dataRenderers.Avatar;
    const allowed = render(<Avatar props={{ name: 'Ada', image: remote }} />);
    expect(srcs(allowed.container)).toEqual([remote]);
    const blocked = render(<Avatar props={{ name: 'Ada', image: 'file:///etc/passwd' }} />);
    expect(srcs(blocked.container)).toEqual([]);
    expect(blocked.container.textContent).toContain('A');
  });

  it('never gives an AvatarGroup a non-HTTPS image source', () => {
    const AvatarGroup = dataRenderers.AvatarGroup;
    const allowed = render(<AvatarGroup props={{ people: [{ name: 'Ada', image: remote }] }} />);
    expect(srcs(allowed.container)).toEqual([remote]);
    const blocked = render(<AvatarGroup props={{ people: [{ name: 'Ada', image: '/private.png' }] }} />);
    expect(srcs(blocked.container)).toEqual([]);
    expect(blocked.container.textContent).toContain('A');
  });

  it('never gives a ProfileCard avatar a non-HTTPS image source', () => {
    const ProfileCard = domainRenderers.ProfileCard;
    const allowed = render(<ProfileCard props={{ name: 'Ada', avatar: remote }} />);
    expect(srcs(allowed.container)).toEqual([remote]);
    const blocked = render(<ProfileCard props={{ name: 'Ada', avatar: 'javascript:void(0)' }} />);
    expect(srcs(blocked.container)).toEqual([]);
    expect(blocked.container.textContent).toContain('A');
  });

  it('never gives an EventCard or RecipeCard image a non-HTTPS source', () => {
    const EventCard = domainRenderers.EventCard;
    const RecipeCard = domainRenderers.RecipeCard;
    const event = { title: 'Meetup', date: '2026-11-14' };
    const recipe = { title: 'Pesto', ingredients: ['Basil'], steps: ['Blend'] };
    for (const image of [remote, 'file:///etc/passwd']) {
      const allowed = render(<EventCard props={{ ...event, image }} />);
      expect(srcs(allowed.container)).toEqual(image === remote ? [remote] : []);
      allowed.unmount();
      const recipeImage = render(<RecipeCard props={{ ...recipe, image }} />);
      expect(srcs(recipeImage.container)).toEqual(image === remote ? [remote] : []);
      recipeImage.unmount();
    }
  });

  it('never gives the standard Image and ImageGrid leaves a non-HTTPS source', () => {
    const Image = cossStandard.Image;
    const ImageGrid = cossStandard.ImageGrid;
    const allowedImage = render(<Image {...{ url: remote, description: 'Remote' }} />);
    expect(srcs(allowedImage.container)).toEqual([remote]);
    allowedImage.unmount();
    const blockedImage = render(<Image {...{ url: 'file:///etc/passwd', description: 'Blocked' }} />);
    expect(srcs(blockedImage.container)).toEqual([]);
    blockedImage.unmount();
    const allowedGrid = render(<ImageGrid {...{ images: [{ url: remote, description: 'Remote' }], columns: 1 }} />);
    expect(srcs(allowedGrid.container)).toEqual([remote]);
    allowedGrid.unmount();
    const blockedGrid = render(<ImageGrid {...{ images: [{ url: '/private.png', description: 'Blocked' }], columns: 1 }} />);
    expect(srcs(blockedGrid.container)).toEqual([]);
  });

  it('applies the same policy through a transcript inline view', async () => {
    const source = `<a2ui>\nsurface("inline")\nroot = Column([ImageGallery([{url: "${remote}", caption: "Remote"}, {url: "file:///etc/passwd", caption: "Blocked"}], 2), Image(url="javascript:void(0)", description="Blocked")])\n</a2ui>`;
    const view = render(<AssistantMarkdown text={source} />);
    await waitFor(() => expect(srcs(view.container)).toEqual([remote]), { timeout: 45000 });
  }, 60000);

  it('keeps the standard Markdown leaf on the same policy', () => {
    const Markdown = cossStandard.Markdown;
    const markdown = render(<Markdown {...{ text: `![local](/private.png) ![remote](${remote})` }} />);
    expect(srcs(markdown.container)).toEqual([remote]);
  });

  it('keeps the standard Video poster on the same policy', () => {
    const Video = cossStandard.Video;
    const allowed = render(<Video {...{ url: remote, posterUrl: remote, title: 'Clip' }} />);
    expect(allowed.container.querySelector('video')?.getAttribute('poster')).toBe(remote);
    allowed.unmount();
    const poster = render(<Video {...{ url: remote, posterUrl: 'file:///etc/passwd', title: 'Clip' }} />);
    expect(poster.container.querySelector('video')?.getAttribute('poster')).toBeNull();
  });
});
