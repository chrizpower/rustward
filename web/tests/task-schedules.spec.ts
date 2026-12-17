import { expect } from '@playwright/test';
import { test } from './fixtures';
import type { ApiRequest } from '../src/api';

test('global and individual schedule pauses are independent of dispatch and task forms', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl);
  const header = page.getByRole('banner');
  const resume = header.getByRole('button', { name: /Resume all schedules$/ });
  const pause = header.getByRole('button', { name: /Pause all schedules$/ });
  const task = page.locator('.entry').filter({ hasText: 'Example task' });
  await expect(page.locator('.entry').filter({ hasText: 'Simple task' })).toContainText('No schedule');
  await expect(task).toContainText('Paused globally');
  await expect(task).toContainText('1 schedule will resume');
  await task.getByRole('button', { name: 'Configure and run ordinary' }).click();
  const input = page.getByLabel('name', { exact: true });
  await input.fill('Keep these inputs');
  await resume.click();
  await expect(task).toContainText('Next due');
  await expect(task.locator('time')).toHaveAttribute('title', / UTC$/);
  await task.getByRole('button', { name: '1 schedule active for ordinary' }).press('Enter');
  await expect(task.getByRole('link', { name: 'example', exact: true })).toHaveAttribute('href', '#schedule/example');
  await expect(task).toContainText('0 0 * * * UTC');
  await expect(task.getByText(/Queued runs can still start/)).toBeVisible();
  await task.getByRole('button', { name: 'Pause schedule example' }).click();
  await expect(task).toContainText('Schedule paused');
  await expect(task.locator('time')).toHaveCount(0);
  await pause.click();
  await expect(task).toContainText('Stays paused after global resume');
  await resume.click();
  await expect(task).toContainText('Schedule paused');
  await task.getByRole('button', { name: 'Resume schedule example' }).click();
  await expect(task).toContainText('1 schedule active');
  await expect(input).toHaveValue('Keep these inputs');
  await header.getByRole('button', { name: /Pause dispatch$/ }).click();
  await expect(task).toContainText('1 schedule active');
  await pause.click();
  await expect(header.getByRole('button', { name: /Resume dispatch$/ })).toBeVisible();
  await task.getByRole('button', { name: 'Run task', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Run #1 · Queued' })).toBeVisible();
});

test('schedule controls show failures and keep the current state', async ({ page, consoleUrl }) => {
  await page.route('**/api', route => {
    const data: ApiRequest = route.request().postDataJSON();
    if (data.operation === 'control' && ['schedule_resume', 'schedule_pause'].includes(data.request.command)) {
      return route.fulfill({ json: { error: 'Closed' } });
    }
    return route.continue();
  });
  await page.goto(consoleUrl);
  const resume = page.getByRole('button', { name: /Resume all schedules$/ });
  await resume.click();
  await expect(page.getByRole('alert')).toHaveText('Admission is closed.');
  await expect(resume).toBeEnabled();
  await page.getByRole('button', { name: 'Paused globally for ordinary' }).click();
  const toggle = page.getByRole('button', { name: 'Pause schedule example' });
  await toggle.click();
  await expect(page.getByRole('alert')).toHaveText('Admission is closed.');
  await expect(toggle).toBeEnabled();
  await expect(page.getByText('1 schedule will resume')).toBeVisible();
});

for (const theme of ['light', 'dark'] as const) {
  test(`schedule decisions stay clear without run links in ${theme} mode`, async ({ page, consoleUrl }) => {
    await page.emulateMedia({ colorScheme: theme });
    const decisions = ['admitted', 'paused', 'admission_closed', 'schedule_queued', 'queue_full', 'too_large'];
    await page.route('**/api', route => {
      const data: ApiRequest = route.request().postDataJSON();
      if (data.operation !== 'control' || data.request.command !== 'schedule_history') return route.continue();
      return route.fulfill({ json: { ok: {
        active: true, paused: false, global_paused: false, checkpoint_ms: 360000, gaps: [],
        occurrences: decisions.map((decision, i) => ({
          decision, due_ms: (i + 1) * 60000, revision: 'a'.repeat(64), run_id: null, run_number: null,
        })),
      } } });
    });
    await page.goto(consoleUrl + '/#schedule/example');
    await expect(page.getByText('Request accepted', { exact: true })).toBeVisible();
    await expect(page.getByText(/^Skipped\./)).toHaveCount(5);
    await expect(page.getByText('Skipped. A run for this schedule was already queued.')).toBeVisible();
  });
}
