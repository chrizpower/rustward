import { expect, type Page } from '@playwright/test';
import type { ApiRequest, RunInfo } from '../src/api';
import { test } from './fixtures';

type Launch = NonNullable<RunInfo['record']>;
const empty = { retained_bytes: 0, observed_bytes: 0, truncated: false };
const silent = { stdout: empty, stderr: empty, synchronized: true, recovered: false };

async function runFixture(page: Page, consoleUrl: string, record: Partial<Launch> | null,
  result: RunInfo['state']['result'] = 'Failure') {
  await page.route('**/api', route => {
    const request: ApiRequest = route.request().postDataJSON();
    if (request.operation !== 'output') return route.continue();
    return route.fulfill({ json: { ok: {
      task_id: 'backup', run_number: '42', repository_branch: 'main',
      admitted_ms: 1000, dispatched_ms: 1500, completed_ms: 84500, observed_ms: 90000,
      state: { phase: 'Completed', result },
      record, submitted_inputs: null, streams: { stdout: null, stderr: null },
    } } });
  });
  await page.goto(consoleUrl + '/#run/' + 'a'.repeat(64));
  await expect(page.getByRole('heading', { name: 'Run #42' })).toBeVisible();
  return page.getByRole('region', { name: 'Run failure' });
}

test('checkout failure shows the next check before output and keeps codes in Details', async ({ page, consoleUrl }) => {
  const panel = await runFixture(page, consoleUrl, {
    start_state: 'rejected', repository_failure: 'storage', cleanup_confirmed: true,
    output_failed: false, review_required: false, log_bytes: 0, output_evidence: silent,
    repository_diagnostic: {
      stage: 'checkout_write', reason: 'no_space', storage: 'checkout', errno: 'ENOSPC',
      cleanup: 'no_eligible', retried: false, reclaimed_bytes: 0,
    },
  });
  await expect(panel).toContainText('could not write the checkout');
  await expect(panel).toContainText('Check free space');
  await expect(panel).toContainText('eligible for cleanup');
  await expect(panel).toContainText('program did not start');
  await expect(panel).not.toContainText('observed no');
  await expect(page.getByText('ENOSPC')).toBeHidden();
  await page.getByText('Details', { exact: true }).press('Enter');
  for (const text of ['checkout_write', 'no_space', 'ENOSPC', 'no_eligible', 'Preparation retry', 'Space reclaimed', 'Retained output']) {
    await expect(page.getByText(text, { exact: true })).toBeVisible();
  }
  await page.setViewportSize({ width: 320, height: 800 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
});

const cases: [string, Partial<Launch> | null, RunInfo['state']['result']][] = [
  ['Repository preparation failed', { repository_failure: 'storage', start_state: 'rejected' }, 'Failure'],
  ['specific error is unavailable', { repository_failure: 'storage', start_state: 'rejected' }, 'Failure'],
  ['retry also failed', { repository_diagnostic: { stage: 'checkout_write', reason: 'no_space',
    cleanup: 'reclaimed', retried: true } }, 'Failure'],
  ['writable run directory, the output directory', { launch_failure: 'work_directory' }, 'Failure'],
  ['storage and permissions for the writable run directory', { launch_failure: 'work_storage' }, 'Failure'],
  ['runtime changed', { launch_failure: 'runtime_changed', start_state: 'rejected' }, 'Failure'],
  ['Output capture setup failed', { capture_setup_failure: 'exists', start_state: 'rejected' }, 'Failure'],
  ['Launch rejected', { start_state: 'rejected' }, 'Failure'],
  ['does not identify the cause', null, 'Failure'],
  ['signal 9', { exit: { Signal: 9 } }, 'Failure'],
  ['Run timed out', { exit: { Signal: 15 }, stop_reason: 'timeout' }, 'Timeout'],
  ['Output capture failed', { output_failed: true, stop_reason: 'capture' }, 'Interruption'],
  ['original byte counts are unknown', { output_failed: true, output_evidence: {
    ...silent, recovered: true,
    stdout: { retained_bytes: 0, observed_bytes: null, truncated: null },
    stderr: { retained_bytes: 0, observed_bytes: null, truncated: null },
  } }, 'Interruption'],
  ['Captured output is unavailable', { log_bytes: 2, output_evidence: {
    ...silent, stderr: { retained_bytes: 2, observed_bytes: 2, truncated: false },
  } }, 'Failure'],
  ['observed no standard output', { exit: { Code: 1 }, output_evidence: silent }, 'Failure'],
  ['Rustward removed output to free space', { log_bytes: 0, output_evidence: {
    ...silent, stderr: { retained_bytes: 2, observed_bytes: 2, truncated: false },
  } }, 'Failure'],
  ['truncated output', { output_evidence: {
    ...silent, stdout: { retained_bytes: 0, observed_bytes: 42, truncated: true },
  } }, 'Failure'],
];

for (const [message, record, result] of cases) {
  test(`run reports ${message}`, async ({ page, consoleUrl }) => {
    const panel = await runFixture(page, consoleUrl, record, result);
    await expect(panel).toContainText(message);
    if (record?.launch_failure?.startsWith('work_')) {
      await page.emulateMedia({ colorScheme: 'dark' });
      await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
      await expect(panel).toContainText(message);
    }
    if (record?.output_evidence !== silent) await expect(panel).not.toContainText('observed no');
    await expect(page.getByRole('button', { name: /^Standard error/ })).toHaveAttribute('aria-expanded', 'false');
  });
}

test('standard error opens when bytes arrive and stays closed after manual collapse', async ({ page, consoleUrl }) => {
  let bytes = Buffer.alloc(0);
  await page.route('**/api', route => {
    const request: ApiRequest = route.request().postDataJSON();
    if (request.operation !== 'output') return route.continue();
    return route.fulfill({ json: { ok: {
      admitted_ms: 1000, dispatched_ms: 1500, completed_ms: null, observed_ms: 90000,
      task_id: 'backup', run_number: '42', state: { phase: 'CleaningUp', result: 'Failure' },
      record: { exit: { Code: 7 } }, submitted_inputs: null,
      streams: { stdout: null, stderr: { next: bytes.length, bytes: [...bytes.subarray(request.stderr)], more: false } },
    } } });
  });
  await page.goto(consoleUrl + '/#run/' + 'a'.repeat(64));
  await expect(page.getByRole('heading', { name: 'Process exited with code 7' })).toBeVisible();
  const toggle = page.getByRole('button', { name: /^Standard error/ });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  bytes = Buffer.from('First line\n');
  await expect(page.getByRole('region', { name: 'Standard error' })).toContainText('First line');
  await toggle.press('Enter');
  bytes = Buffer.from('First line\nSecond line\n');
  await expect(toggle).toContainText('2 lines');
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
});
