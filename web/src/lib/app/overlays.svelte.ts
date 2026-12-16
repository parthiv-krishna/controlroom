// In-app replacements for window.confirm/prompt, and toasts. No native dialogs anywhere.
import type { SessionRef } from './view.svelte';

export interface DialogRequest {
  kind: 'confirm' | 'ask';
  title: string;
  body?: string;
  value?: string;
  placeholder?: string;
  hint?: string;
  ok?: string;
  danger?: boolean;
  multiline?: boolean;
}

export class Dialogs {
  current = $state<(DialogRequest & { resolve: (v: string | boolean | null) => void }) | null>(null);

  confirm(o: Omit<DialogRequest, 'kind'>): Promise<boolean> {
    return this.open({ ...o, kind: 'confirm' }).then((v) => v === true);
  }

  /** Resolves to the trimmed text, or null when cancelled or empty. */
  ask(o: Omit<DialogRequest, 'kind'>): Promise<string | null> {
    return this.open({ ...o, kind: 'ask' }).then((v) => (typeof v === 'string' && v.trim() ? v.trim() : null));
  }

  close(value: string | boolean | null): void {
    const d = this.current;
    this.current = null;
    d?.resolve(value);
  }

  private open(request: DialogRequest): Promise<string | boolean | null> {
    this.current?.resolve(null);
    return new Promise((resolve) => (this.current = { ...request, resolve }));
  }
}

export interface Toast {
  id: number;
  text: string;
  level: 'info' | 'ok' | 'warn' | 'error';
  /** Offers an Open button. */
  session?: SessionRef;
  /** Offers a Start button for this agent (a call failed because it is stopped). */
  agent?: string;
}

/** What a toast offers besides its text. */
export interface ToastOffer {
  session?: SessionRef;
  agent?: string;
}

/** How long a toast shows. */
export const TOAST_MS = 4500;

/** Toasts; an identical one (text, level and offer) while one shows collapses into it. */
export class Toasts {
  list = $state<Toast[]>([]);
  private next = 1;
  private readonly timers = new Map<number, ReturnType<typeof setTimeout>>();

  show(text: string, level: Toast['level'] = 'info', offer: ToastOffer = {}): void {
    const same = this.list.find((t) => t.text === text && t.level === level && t.session?.id === offer.session?.id && t.agent === offer.agent);
    const id = same?.id ?? this.next++;
    if (!same) this.list.push({ id, text, level, ...offer });
    clearTimeout(this.timers.get(id));
    this.timers.set(
      id,
      setTimeout(() => this.dismiss(id), TOAST_MS),
    );
  }

  dismiss(id: number): void {
    clearTimeout(this.timers.get(id));
    this.timers.delete(id);
    this.list = this.list.filter((t) => t.id !== id);
  }
}
