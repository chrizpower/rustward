import { expect } from '@playwright/test';
import { test } from './fixtures';

test('submit and cancel specific runs from Tasks', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#tasks');
  await page.getByRole('button', { name: /Pause dispatch$/ }).click();
  const runs = page.getByRole('table', { name: 'Queued and active runs' });

  async function submit() {
    await page.getByRole('button', { name: 'Run task hold', exact: true }).click();
    await page.getByLabel('name', { exact: true }).fill('sample');
    await page.getByRole('button', { name: 'Run task', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Run task hold', exact: true })).toBeEnabled();
    const accepted = page.getByRole('status').filter({ hasText: 'Request accepted.' });
    await expect(accepted).toContainText('Queued');
    const run = await accepted.getByRole('link').getAttribute('href');
    expect(run).toMatch(/^#run\//);
    await expect(page).toHaveURL(/#tasks$/);
    return runs.getByRole('row').filter({ has: page.locator(`a[href="${run}"]`) });
  }

  const first = await submit();
  const second = await submit();
  await expect(runs.getByRole('row').filter({ hasText: 'Queued' })).toHaveCount(2);
  await first.getByRole('button', { name: /^Cancel run / }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Run cancelled.' })).toBeVisible();
  await expect(first).toHaveCount(0);
  await expect(second).toContainText('Queued');

  await page.getByRole('button', { name: /Resume dispatch$/ }).click();
  await expect(second).toContainText('Running');
  await second.getByRole('button', { name: /^Cancel run / }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Cancellation requested.' })).toBeVisible();
  await expect(page.getByText('No queued or active runs.')).toBeVisible();
  await expect(page).toHaveURL(/#tasks$/);
});
