import { expect } from '@playwright/test';
import type { ApiRequest } from '../src/api';
import { duration } from '../src/view';
import { test } from './fixtures';

test('duration handles unavailable times, clock changes and unit boundaries', () => {
  expect(duration(null, 100)).toBe('—');
  expect(duration(100, null)).toBe('—');
  expect(duration(100, 99)).toBe('—');
  expect(duration(100, 100)).toBe('0 ms');
  expect(duration(100, 1099)).toBe('999 ms');
  expect(duration(100, 1100)).toBe('1 s');
  expect(duration(0, 59_999)).toBe('59.999 s');
  expect(duration(0, 60_000)).toBe('1 min 0 s');
  expect(duration(0, 3_661_000)).toBe('1 h 1 min 1 s');
});

test('run numbers span tasks and queue cancellation has no execution time', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl);
  await page.getByRole('button', { name: /Pause dispatch$/ }).click();
  await page.getByRole('button', { name: 'Run task simple' }).click();
  await page.getByRole('link', { name: 'Run #1', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Run #1' })).toBeVisible();
  await page.getByRole('button', { name: 'Cancel run' }).click();
  await expect(page.getByText('Completed · Cancellation')).toBeVisible();
  const values = page.getByLabel('Run statistics').locator('dd');
  await expect(values).toHaveText(['—', /^\d+(\.\d+)? (ms|s)$/]);
  await page.getByRole('link', { name: 'Tasks', exact: true }).click();
  await page.getByRole('link', { name: 'Example task' }).click();
  await page.getByLabel('name', { exact: true }).fill('numbering');
  await page.getByRole('button', { name: 'Run task' }).click();
  await expect(page.getByRole('heading', { name: 'Run #2' })).toBeVisible();
  const url = page.url();
  await page.getByRole('link', { name: 'Queue', exact: true }).click();
  await expect(page.getByRole('columnheader', { name: 'Queue time' })).toBeVisible();
  await page.getByRole('link', { name: 'View run #2' }).click();
  await expect(page).toHaveURL(url);
});

test('completed run shows timing, exit and output size with IDs behind a disclosure', async ({ page, consoleUrl }) => {
  const id = 'a'.repeat(64);
  const commit = 'b'.repeat(40);
  const version = 'c'.repeat(64);
  await page.route('**/api', route => {
    const request: ApiRequest = route.request().postDataJSON();
    if (request.operation !== 'output') return route.continue();
    return route.fulfill({ json: { ok: {
      task_id: 'backup', run_number: '42', repository_branch: 'main',
      admitted_ms: 1000, dispatched_ms: 1500, completed_ms: 84500, observed_ms: 90000,
      state: { phase: 'Completed', result: 'Success' },
      record: {
        repository_commit: commit, python_environment_version: version, exit: { Code: 0 },
        output_evidence: { stdout: { retained_bytes: 1200 }, stderr: { retained_bytes: 34 } },
      },
      submitted_inputs: null, streams: { stdout: null, stderr: null },
    } } });
  });
  await page.goto(consoleUrl + '/#run/' + id);
  await expect(page.getByRole('heading', { name: 'Run #42' })).toBeVisible();
  await expect(page.getByLabel('Run statistics').locator('dd')).toHaveText(['1 min 23 s', '500 ms', '0', '1,234 B']);
  for (const text of [id, 'main', commit, version]) await expect(page.getByText(text, { exact: true })).toBeHidden();
  await page.getByText('Details').press('Enter');
  for (const text of [id, 'main', commit, version]) await expect(page.getByText(text, { exact: true })).toBeVisible();
  await expect(page.getByText('1970-01-01 00:01:24.500 UTC')).toBeVisible();
  await page.setViewportSize({ width: 320, height: 800 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
});

test('history and run details show the same duration after completion', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl);
  await page.getByRole('button', { name: 'Run task simple' }).click();
  await page.getByRole('link', { name: 'Run #1', exact: true }).click();
  await expect(page.getByText('Completed · Success')).toBeVisible();
  const values = page.getByLabel('Run statistics').locator('dd');
  await expect(values).toHaveText([/^\d+(\.\d+)? s$/, / (ms|s)$/, '0', /^\d+ B$/]);
  const elapsed = await values.first().innerText();
  await page.getByRole('link', { name: 'Runs', exact: true }).click();
  const row = page.getByRole('row').filter({ has: page.getByRole('link', { name: 'View run #1' }) });
  await expect(row.getByRole('cell', { name: elapsed, exact: true })).toBeVisible();
});
