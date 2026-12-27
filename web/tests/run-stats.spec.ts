import { expect } from '@playwright/test';
import type { ApiRequest, RunInfo } from '../src/api';
import { duration } from '../src/view';
import { test } from './fixtures';

test.use({ timezoneId: 'America/New_York', locale: 'en-US' });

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
  const completed = page.locator('time[datetime="1970-01-01T00:01:24.500Z"]');
  await expect(completed).toHaveText('Dec 31, 1969, 19:01');
  await completed.hover();
  await expect(completed).toHaveAttribute('title', '1970-01-01 00:01:24.500 UTC');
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

test('schedule timestamps show repeated local hours with distinct UTC times on hover', async ({ page, consoleUrl }) => {
  await page.route('**/api', route => {
    const request: ApiRequest = route.request().postDataJSON();
    if (request.operation !== 'schedules') return route.continue();
    return route.fulfill({ json: { ok: { total: 1, items: [{
      id: 'hourly', task_id: 'simple', paused: false, cron: '30 * * * *',
      last_ms: Date.parse('2025-11-02T05:30:00Z'), next_ms: Date.parse('2025-11-02T06:30:00Z'),
    }] } } });
  });
  await page.clock.setFixedTime(new Date('2025-07-01T12:00:00Z'));
  await page.goto(consoleUrl + '/#schedules');
  await expect(page.getByText('30 * * * * UTC')).toBeVisible();
  const times = page.locator('table time');
  await expect(times).toHaveText(['Nov 2, 01:30', 'Nov 2, 01:30']);
  await expect(times.first()).toHaveAttribute('title', '2025-11-02 05:30:00 UTC');
  await expect(times.last()).toHaveAttribute('title', '2025-11-02 06:30:00 UTC');
});

for (const [theme, recovered] of [['light', false], ['dark', true]] as const) {
  test(`cleanup progress follows the active run in ${theme} mode`, async ({ page, consoleUrl }) => {
    await page.emulateMedia({ colorScheme: theme });
    let phase = 'CleaningUp';
    let cleanup: RunInfo['cleanup'];
    await page.route('**/api', route => {
      const request: ApiRequest = route.request().postDataJSON();
      if (request.operation !== 'output') return route.continue();
      return route.fulfill({ json: { ok: {
        task_id: 'backup', run_number: '42', state: { phase, result: 'Success' },
        admitted_ms: 1000, dispatched_ms: 1500, observed_ms: 90000,
        completed_ms: phase === 'Completed' ? 90000 : null,
        cleanup, record: { exit: { Code: 0 }, log_bytes: phase === 'Completed' ? 12 : 2048 }, submitted_inputs: null,
        streams: { stdout: null, stderr: null },
      } } });
    });
    await page.goto(consoleUrl + '/#run/' + 'a'.repeat(64));
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(page.getByText('Cleaning up · Success')).toBeVisible();
    const stats = page.getByLabel('Run statistics');
    await expect(stats).not.toContainText('Waiting for');
    cleanup = { reason: 'unit_stop', elapsed_ms: 0, recovered };
    const timeLabel = recovered ? 'Cleanup time since recovery' : 'Cleanup time';
    await expect(stats.getByText(timeLabel, { exact: true })).toBeVisible();
    await expect(stats.getByText('0 ms', { exact: true })).toBeVisible();
    await expect(stats.getByText('The systemd unit to stop after program exit')).toBeVisible();
    await page.setViewportSize({ width: 320, height: 800 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
    cleanup = { reason: 'output_capture', elapsed_ms: 65000, recovered };
    await expect(stats.getByText('Output capture to finish')).toBeVisible();
    await expect(stats.getByText('1 min 5 s')).toBeVisible();
    await page.getByText('Details', { exact: true }).click();
    await expect(page.getByText('Output reservation', { exact: true })).toBeVisible();
    await expect(page.getByText('2,048 B', { exact: true })).toBeVisible();
    phase = 'Completed';
    await expect(page.getByText('Completed · Success')).toBeVisible();
    await expect(page.getByText('Output reservation', { exact: true })).toHaveCount(0);
    await expect(page.getByText('Retained output', { exact: true })).toBeVisible();
    await expect(page.getByText('12 B', { exact: true })).toBeVisible();
    await expect(stats).not.toContainText('Waiting for');
    await expect(stats).not.toContainText('Cleanup time');
  });
}
