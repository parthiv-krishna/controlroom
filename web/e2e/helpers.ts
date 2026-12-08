import { expect, type Page } from '@playwright/test';
import type { ChangeBody, RecordedCall } from '../src/lib/api/fixture';
import type { SessionDetail, TimelineOp } from '../src/lib/protocol';

/** Fixture ids (web/fixtures/controlroom.json). */
export const M = { devbox: '01JAM000000000000000000001', buildbox: '01JAM000000000000000000002' };
/**
 * Profile ids: the committed fixture's only profile, and the three of `?profiles=3`
 * (web/fixtures/profiles.json: Orchard is the only one, Lantern shares devbox, Quill is private).
 */
export const P = { only: '01JAF000000000000000000001', orchard: '01JAF000000000000000000001', lantern: '01JAF000000000000000000002', quill: '01JAF000000000000000000003' };
export const S = {
  auth: '01JAS000000000000000000001',
  flaky: '01JAS000000000000000000002',
  jobs: '01JAS000000000000000000003',
  release: '01JAS000000000000000000004',
  blog: '01JAS000000000000000000006',
  coord: '01JAS000000000000000000011',
  svelte: '01JAS000000000000000000009',
  sweep8k: '01JAS000000000000000000013',
  dedupe: '01JAS000000000000000000014',
  deploy: '01JAS000000000000000000015',
  inbox: '01JAS000000000000000000018',
};

/** Opens the fixture build with the scripted feed paused (deterministic), optionally at a session. */
export async function start(page: Page, session?: string, query = 'paused'): Promise<void> {
  await page.goto(`/?${query}${session ? `#/s/${session}` : ''}`);
  await expect(page.getByRole('listbox', { name: 'Session list' })).toBeVisible();
}

/** The calls the app made, as recorded by the fixture transport. */
export async function calls(page: Page, method?: string): Promise<RecordedCall[]> {
  const all = await page.evaluate(() => window.__fixture?.calls ?? []);
  return method ? all.filter((c) => c.method === method) : all;
}

/** Sends state changes on the fixture's state feed (numbered after the last revision). */
export async function emitState(page: Page, changes: ChangeBody[]): Promise<void> {
  await page.evaluate((changes) => window.__fixture?.emitState(changes), changes);
}

/** Sends timeline ops on a subscribed session's feed (at its current head). */
export async function emitSession(page: Page, id: string, ops: TimelineOp[]): Promise<void> {
  await page.evaluate(({ id, ops }) => window.__fixture?.emitSession(id, ops), { id, ops });
}

/** Changes fields of a session's detail (one the fixture has), and sends it if the session is subscribed. */
export async function patchDetail(page: Page, id: string, patch: Partial<SessionDetail>): Promise<void> {
  await page.evaluate(
    ({ id, patch }) => {
      const f = window.__fixture!;
      // SAFETY: the fixture transport keeps its fixture in a private field; tests read its details.
      const details = (f as unknown as { fixture: { details: Record<string, SessionDetail> } }).fixture.details;
      f.setDetail(id, { ...details[id], ...patch });
    },
    { id, patch },
  );
}

/** Plays a session's next `n` recorded timeline steps (web/fixtures/timelines.json). */
export async function advance(page: Page, id: string, n = 1): Promise<number> {
  return page.evaluate(({ id, n }) => window.__fixture?.advance(id, n) ?? 0, { id, n });
}

/**
 * How many elements show `text` on screen: visible, and not clipped away by the viewport or a
 * scrolling ancestor (rows rendered above or below a scrolled timeline don't count; tooltips
 * never do).
 */
export async function shownCount(page: Page, text: string): Promise<number> {
  return page
    .getByText(text)
    .filter({ visible: true })
    .evaluateAll((els) =>
      els.filter((el) => {
        const r = el.getBoundingClientRect();
        let [top, bottom, left, right] = [Math.max(r.top, 0), Math.min(r.bottom, innerHeight), Math.max(r.left, 0), Math.min(r.right, innerWidth)];
        for (let p = el.parentElement; p; p = p.parentElement) {
          const css = getComputedStyle(p);
          if (css.overflowX === 'visible' && css.overflowY === 'visible') continue;
          const c = p.getBoundingClientRect();
          [top, bottom, left, right] = [Math.max(top, c.top), Math.min(bottom, c.bottom), Math.max(left, c.left), Math.min(right, c.right)];
        }
        return bottom > top && right > left;
      }).length,
    );
}
