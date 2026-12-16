import { describe, expect, it } from 'vitest';
import type { AutoContinueInfo, AutoContinueStatus } from '../protocol';
import { acSwitch, showsSwitch } from './autocontinue';

const ac = (status: AutoContinueStatus, reason: string | null = null): AutoContinueInfo => ({ status, reason, runs_used: 3, budget: 10 });

describe('acSwitch', () => {
  it('is on only while enabled and not paused', () => {
    expect(acSwitch(ac('on'))).toEqual({ on: true, paused: false, detail: null });
    expect(acSwitch(ac('on', 'waiting on the test run'))).toEqual({ on: true, paused: false, detail: 'waiting on the test run' });
    expect(acSwitch(ac('off'))).toEqual({ on: false, paused: false, detail: null });
  });

  it('shows a pause as off, with its reason', () => {
    expect(acSwitch(ac('paused', 'Cancelled by the user'))).toEqual({ on: false, paused: true, detail: 'Paused: Cancelled by the user' });
    expect(acSwitch(ac('stalled', '3 runs without progress')).detail).toBe('Paused: 3 runs without progress');
    expect(acSwitch(ac('budget', 'Budget of 10 runs used'))).toMatchObject({ on: false, paused: true });
    expect(acSwitch(ac('stalled')).detail).toBe('Paused: stalled');
  });
});

describe('showsSwitch', () => {
  it('shows with todos, or while auto-continue is off or paused; never for an unknown status', () => {
    expect(showsSwitch(0, ac('on'))).toBe(false);
    expect(showsSwitch(2, ac('on'))).toBe(true);
    expect(showsSwitch(0, ac('off'))).toBe(true);
    expect(showsSwitch(0, ac('paused', 'Cancelled by the user'))).toBe(true);
    expect(showsSwitch(2, ac('unknown'))).toBe(false);
  });
});
