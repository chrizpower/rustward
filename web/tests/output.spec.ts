import { expect, type Locator, type Page } from '@playwright/test';
import type { ApiRequest } from '../src/api';
import { test } from './fixtures';

async function liveOutput(page: Page, consoleUrl: string, initial: string) {
  let output = Buffer.from(initial);
  await page.route('**/api', route => {
    const request: ApiRequest = route.request().postDataJSON();
    if (request.operation !== 'output') return route.continue();
    const bytes = output.subarray(request.stdout, request.stdout + 16_384);
    const next = request.stdout + bytes.length;
    return route.fulfill({ json: { ok: {
      state: { phase: 'Running', result: null },
      record: null,
      submitted_inputs: null,
      streams: {
        stdout: { next, bytes: [...bytes], more: next < output.length },
        stderr: { next: 0, bytes: [], more: false },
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

test('paused output stays readable when new text exceeds the display limit', async ({ page, consoleUrl }) => {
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
  await expect(region).not.toContainText('First line');
  await expect(page.getByText(/Showing recent output/)).toBeVisible();
  await expectLatest(region);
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
