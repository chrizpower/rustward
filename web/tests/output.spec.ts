import { readFile } from 'node:fs/promises';
import { expect, type Locator, type Page } from '@playwright/test';
import type { ApiRequest } from '../src/api';
import { test } from './fixtures';

async function liveOutput(page: Page, consoleUrl: string, initial: string, error = Buffer.alloc(0)) {
  let output = Buffer.from(initial);
  await page.route('**/api', route => {
    const request: ApiRequest = route.request().postDataJSON();
    if (request.operation !== 'output') return route.continue();
    const bytes = output.subarray(request.stdout, request.stdout + 16_384);
    const next = request.stdout + bytes.length;
    const diagnostics = error.subarray(request.stderr, request.stderr + 16_384);
    const end = request.stderr + diagnostics.length;
    return route.fulfill({ json: { ok: {
      task_id: 'simple', run_number: '1', admitted_ms: 0, dispatched_ms: 10, completed_ms: null, observed_ms: 100,
      state: { phase: 'Running', result: null },
      record: null,
      submitted_inputs: null,
      streams: {
        stdout: { next, bytes: [...bytes], more: next < output.length },
        stderr: { next: end, bytes: [...diagnostics], more: end < error.length },
      },
    } } });
  });
  await page.goto(consoleUrl + '/#run/1');
  const region = page.getByRole('region', { name: 'Standard output' });
  await expect(region).toContainText(initial.trimEnd());
  return {
    region,
    append(text: string) { output = Buffer.concat([output, Buffer.from(text)]); },
  };
}

async function expectLatest(region: Locator) {
  await expect.poll(() => region.evaluate(node =>
    node.scrollTop > 0 && node.scrollHeight - node.scrollTop - node.clientHeight < 2
  )).toBe(true);
}

test('scrolling to the bottom resumes live output', async ({ page, consoleUrl }) => {
  const { region, append } = await liveOutput(page, consoleUrl, 'Progress\n'.repeat(100));
  await expectLatest(region);
  await region.press('Home');
  await expect(page.getByText(/Follow paused/)).toBeVisible();
  append('First update\nSecond update\n');
  await expect(page.getByText(/2 new lines/)).toBeVisible();
  await expect(region).toHaveJSProperty('scrollTop', 0);

  await region.press('End');
  await expect(page.getByText('Following output')).toBeVisible();
  await expect(page.getByRole('button', { name: /Jump to latest/ })).toBeHidden();
  append('Third update\n');
  await expect(region).toContainText('Third update');
  await expectLatest(region);
});

test('long output stays readable from the first through the last line', async ({ page, consoleUrl }) => {
  const { region, append } = await liveOutput(page, consoleUrl, 'First line\n' + 'Progress\n'.repeat(100));
  await expectLatest(region);
  await region.press('Home');
  const jump = page.getByRole('button', { name: /Jump to latest/ });
  await expect(jump).toBeVisible();
  append(('x'.repeat(63) + '\n').repeat(4096) + 'Last line\n');
  await expect(page.getByText(/4097 new lines/)).toBeVisible();
  await expect(region).toContainText('First line');
  await expect(region).toHaveJSProperty('scrollTop', 0);

  await jump.press('Enter');
  await expect(region).toContainText('Last line');
  await expectLatest(region);
  await expect(region.locator('[data-line]').last()).toHaveAttribute('data-line', '4198');
  await region.press('Home');
  await expect(region.locator('[data-line="1"]')).toBeInViewport();
  await expect(region).toContainText('First line');
  for (const line of [600, 400]) {
    const target = region.locator(`[data-line="${line}"]`);
    await target.evaluate(node => node.scrollIntoView({ block: 'center' }));
    await expect(target).toBeInViewport();
    await expect(region.locator('[data-line]').first()).toHaveAttribute('data-line', line === 600 ? '257' : '1');
    await expect(target).toBeInViewport();
  }
  await region.evaluate(node => node.scrollTop = node.scrollHeight / 2);
  await expect.poll(() => region.evaluate(node => {
    const top = node.getBoundingClientRect().top;
    return Array.from(node.querySelectorAll('[data-line]')).some(line => {
      const y = line.getBoundingClientRect().top;
      return y > top && y < top + node.clientHeight;
    });
  })).toBe(true);
  const numbers = await region.locator('[data-line]').evaluateAll(nodes => nodes.map(n => Number(n.getAttribute('data-line'))));
  expect(numbers[0]).toBeGreaterThan(1);
  expect(numbers).toEqual(numbers.map((_, i) => numbers[0] + i));
  await region.press('End');
  await expectLatest(region);
  await expect(region).toContainText('Last line');
  await page.getByRole('searchbox').fill('First line');
  await expect(region.locator('mark.current')).toBeInViewport();
});

test('search moves between literal matches with keys and buttons', async ({ page, consoleUrl }) => {
  const { region } = await liveOutput(page, consoleUrl, '[Check] first\n' + 'Progress\n'.repeat(100) + '[check] last\n');
  const search = page.getByRole('searchbox', { name: 'Find in output' });
  const previous = page.getByRole('button', { name: 'Previous match' });
  const next = page.getByRole('button', { name: 'Next match' });
  const first = page.getByText('1 / 2', { exact: true });
  const second = page.getByText('2 / 2', { exact: true });
  await search.fill('[check]');
  await expect(first).toBeVisible();
  await expect(region.locator('mark')).toHaveText(['[Check]', '[check]']);
  await expect(region).toHaveJSProperty('scrollTop', 0);
  await search.press('Enter');
  await expect(second).toBeVisible();
  await expectLatest(region);
  await search.press('Shift+Enter');
  await expect(first).toBeVisible();
  await previous.click();
  await expect(second).toBeVisible();
  await next.click();
  await expect(first).toBeVisible();
  await search.fill('missing');
  await expect(page.getByText('No matches')).toBeVisible();
  await expect(previous).toBeDisabled();
  await expect(next).toBeDisabled();
  await expect(region.locator('mark')).toHaveCount(0);
});

test('downloads preserve all bytes of both streams even with a search and a closed drawer', async ({ page, consoleUrl }) => {
  const initial = 'Start\r\n';
  const remainder = 'hello ☀\n'.repeat(30_000) + 'final';
  const error = Buffer.concat([Buffer.from('Warning\r\n'.repeat(32_000)), Buffer.from([0, 255, 13])]);
  const { append, region } = await liveOutput(page, consoleUrl, initial, error);
  append(remainder);
  await expect(region).toContainText('final');
  await page.getByRole('searchbox').fill('Start');
  await expect(region.locator('mark.current')).toBeInViewport();
  for (const [name, stream, bytes] of [
    ['standard output', 'stdout', Buffer.from(initial + remainder)],
    ['standard error', 'stderr', error],
  ] as const) {
    const ready = page.waitForEvent('download');
    await page.getByRole('button', { name: `Download ${name}` }).click();
    const file = await ready;
    expect(file.suggestedFilename()).toBe(`run-1-${stream}.log`);
    expect((await readFile(await file.path())).equals(bytes)).toBe(true);
  }
  const drawer = page.getByRole('button', { name: /^Standard error/ });
  await expect(drawer).toHaveAttribute('aria-expanded', 'false');
  await drawer.click();
  const diagnostics = page.getByRole('region', { name: 'Standard error' });
  await expect(diagnostics.locator('[data-line="1"]')).toBeInViewport();
  await diagnostics.press('End');
  await expect(diagnostics.locator('[data-line="32001"]')).toBeInViewport();
  await diagnostics.press('Home');
  await expect(diagnostics.locator('[data-line="1"]')).toBeInViewport();
});

for (const completed of [true, false]) {
  test(`${completed ? 'completed' : 'active'} run opens at the end before history arrives`, async ({ page, consoleUrl }) => {
    const prefix = Buffer.from('First line\n' + 'Before\n'.repeat(25_000) + 'Split ☀');
    const tail = Buffer.from('\n' + 'Latest\n'.repeat(1000) + 'Last line\n');
    const data = Buffer.concat([prefix, tail]);
    const start = prefix.length - 1;
    let release!: () => void;
    const blocked = new Promise<void>(resolve => release = resolve);
    const live = Buffer.from(completed ? '' : 'New line\n');
    await page.route('**/api', async route => {
      const request: ApiRequest = route.request().postDataJSON();
      if (request.operation !== 'output') return route.continue();
      const range = request.stdout_history;
      if (range) await blocked;
      const bytes = request.stdout_tail ? data.subarray(start) :
        request.stdout === data.length ? live : Buffer.alloc(0);
      const history = range && [...data.subarray(range[0], Math.min(range[0] + 65_536, range[1]))];
      return route.fulfill({ json: { ok: {
        task_id: 'simple', run_number: '1', admitted_ms: 0, dispatched_ms: 10, observed_ms: 100,
        completed_ms: completed ? 100 : null, record: null, submitted_inputs: null,
        state: completed ? { phase: 'Completed', result: 'Success' } : { phase: 'Running', result: null },
        streams: {
          stdout: { next: (request.stdout_tail ? start : request.stdout) + bytes.length,
            bytes: [...bytes], more: false, history },
          stderr: null,
        },
      } } });
    });
    await page.goto(consoleUrl + '/#run/1');
    const region = page.getByRole('region', { name: 'Standard output' });
    const download = page.getByRole('button', { name: 'Download standard output' });
    await expect(region).toContainText('Last line');
    await expectLatest(region);
    await expect(download).toBeDisabled();
    await expect(page.getByRole('button', { name: 'Copy standard output' })).toBeDisabled();
    if (!completed) {
      await region.evaluate(node => node.scrollTop -= 300);
      await expect(page.getByText('Follow paused')).toBeVisible();
    }
    const distance = () => region.evaluate(node => node.scrollHeight - node.scrollTop);
    const before = await distance();
    const lineHeight = await region.evaluate(node => parseFloat(getComputedStyle(node).lineHeight));
    release();
    await expect(download).toBeEnabled();
    if (completed) {
      await expectLatest(region);
    } else {
      await expect(page.getByText(/Follow paused · 1 new line/)).toBeVisible();
      await expect(region).toContainText('New line');
      expect(Math.abs(await distance() - before - lineHeight)).toBeLessThan(2);
    }
    await expect(region.locator('[data-line]').last()).toHaveAttribute('data-line', completed ? '26003' : '26004');
    await page.getByRole('searchbox').fill('Split ☀');
    await expect(region.locator('mark.current')).toBeInViewport();
    await region.press('Home');
    await expect(region).toContainText('First line');
    const ready = page.waitForEvent('download');
    await download.click();
    expect((await readFile(await (await ready).path())).equals(Buffer.concat([data, live]))).toBe(true);
  });
}

test('copy includes all text outside the viewport and works with standard error collapsed', async ({ page, context, consoleUrl }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin: consoleUrl });
  const initial = 'Starting\n';
  const rest = 'Progress ☀\n'.repeat(4000) + 'Done\n';
  const error = 'Warning: check the log\n'.repeat(1000);
  const { region, append } = await liveOutput(page, consoleUrl, initial, Buffer.from(error));
  append(rest);
  await expect(region).toContainText('Done');
  await page.getByRole('searchbox').fill('Starting');
  await expect(region.locator('mark.current')).toBeInViewport();
  await expect(region).not.toContainText('Done');
  for (const [label, text] of [['standard output', initial + rest], ['standard error', error]]) {
    const copy = page.getByRole('button', { name: `Copy ${label}` });
    await copy.click();
    await expect(copy).toHaveText('Copied');
    await expect(page.getByRole('status').filter({ hasText: `Copied ${label}.` })).toHaveCount(1);
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(text);
  }
  await expect(page.getByRole('button', { name: /^Standard error/ })).toHaveAttribute('aria-expanded', 'false');
  await expect(region.locator('mark.current')).toBeInViewport();
});

test('copy is disabled for empty streams and reports clipboard errors', async ({ page, consoleUrl }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: {
      writeText: async () => { throw new DOMException('Denied', 'NotAllowedError'); },
    } });
  });
  await liveOutput(page, consoleUrl, 'Only standard output');
  await expect(page.getByRole('button', { name: 'Copy standard error' })).toBeDisabled();
  await page.getByRole('button', { name: 'Copy standard output' }).press('Enter');
  await expect(page.getByText('Could not copy standard output. Try Download.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Download standard output' })).toBeEnabled();
});
