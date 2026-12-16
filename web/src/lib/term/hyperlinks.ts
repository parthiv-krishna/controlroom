// Hyperlinks in terminal output (OSC 8) come from the guest: only http(s) links open, in a new
// tab that can't reach this page, and no dialog shows text the guest chose.
import type { ILinkHandler } from '@xterm/xterm';

/** Whether `uri` is an http(s) URL. */
export function isWebLink(uri: string): boolean {
  try {
    const { protocol } = new URL(uri);
    return protocol === 'http:' || protocol === 'https:';
  } catch {
    return false;
  }
}

/** xterm's handler for the links in terminal output. */
export const linkHandler: ILinkHandler = {
  activate: (_event, uri) => {
    if (isWebLink(uri)) window.open(uri, '_blank', 'noopener,noreferrer');
  },
};
