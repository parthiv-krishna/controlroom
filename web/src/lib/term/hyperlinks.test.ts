import { afterEach, describe, expect, it, vi } from 'vitest';
import { linkHandler } from './hyperlinks';

const click = new MouseEvent('click');
const range = { start: { x: 1, y: 1 }, end: { x: 10, y: 1 } };

describe('linkHandler', () => {
  afterEach(() => vi.restoreAllMocks());

  it('opens an http(s) link in a new tab without a dialog', () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    const confirm = vi.spyOn(window, 'confirm');
    linkHandler.activate(click, 'https://example.com/docs', range);
    linkHandler.activate(click, 'HTTP://example.com/', range);
    expect(open.mock.calls).toEqual([
      ['https://example.com/docs', '_blank', 'noopener,noreferrer'],
      ['HTTP://example.com/', '_blank', 'noopener,noreferrer'],
    ]);
    expect(confirm).not.toHaveBeenCalled();
  });

  it('ignores every other scheme', () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    const confirm = vi.spyOn(window, 'confirm');
    for (const uri of ['javascript:alert(1)', 'file:///etc/passwd', 'data:text/html,hi', 'about:blank', 'not a url']) {
      linkHandler.activate(click, uri, range);
    }
    expect(open).not.toHaveBeenCalled();
    expect(confirm).not.toHaveBeenCalled();
  });
});
