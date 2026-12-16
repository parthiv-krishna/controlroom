// Keys and terminals (spec §13, §22): a focused terminal takes every key, Ctrl-h/j/k/l included
// (backspace, newline, kill and clear in a shell). Ctrl-\ then h, j, k or l moves the pane focus
// out of it instead; Ctrl-\ twice types one Ctrl-\. On the phone an extra-keys row stands in for
// the keys a touch keyboard lacks.

/** The prefix that lets the next h/j/k/l move the pane focus: Ctrl-\. */
export const isPrefix = (e: KeyboardEvent): boolean => e.ctrlKey && !e.altKey && !e.metaKey && e.key === '\\';

/** The pane direction a key after the prefix means (h, j, k or l, with or without Ctrl). */
export function paneKey(e: KeyboardEvent): 'h' | 'j' | 'k' | 'l' | null {
  if (e.altKey || e.metaKey || e.shiftKey) return null;
  const k = e.key.toLowerCase();
  return k === 'h' || k === 'j' || k === 'k' || k === 'l' ? k : null;
}

/** Marks a terminal's element: the global key handlers leave its keys to it. */
export const TERMINAL_ATTR = 'data-terminal';

/** Whether `target` is in a terminal. */
export const inTerminal = (target: EventTarget | null): boolean => target instanceof Element && !!target.closest(`[${TERMINAL_ATTR}]`);

/** The phone's extra keys: a label, an accessible name and the bytes it types; `Ctrl` is a one-shot modifier. */
export const EXTRA_KEYS: readonly { label: string; name: string; seq: string }[] = [
  { label: 'Esc', name: 'Escape', seq: '\x1b' },
  { label: 'Tab', name: 'Tab', seq: '\t' },
  { label: 'Ctrl', name: 'Control', seq: '' },
  { label: '←', name: 'Left', seq: '\x1b[D' },
  { label: '↑', name: 'Up', seq: '\x1b[A' },
  { label: '↓', name: 'Down', seq: '\x1b[B' },
  { label: '→', name: 'Right', seq: '\x1b[C' },
  { label: '|', name: 'Pipe', seq: '|' },
  { label: '~', name: 'Tilde', seq: '~' },
  { label: '/', name: 'Slash', seq: '/' },
];

/** The control character for a typed character (`c` → ETX), or null if it has none. */
export function ctrlChar(ch: string): string | null {
  if (ch.length !== 1) return null;
  const code = ch.toUpperCase().charCodeAt(0);
  // @ A–Z [ \ ] ^ _ map to 0x00–0x1f.
  return code >= 0x40 && code <= 0x5f ? String.fromCharCode(code - 0x40) : null;
}
