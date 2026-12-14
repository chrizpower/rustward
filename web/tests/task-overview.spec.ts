import { expect } from '@playwright/test';
import { loseFirstSubmissionResponse, test } from './fixtures';

test('one click submits a task without inputs and keeps Tasks open', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#tasks');
  await page.getByRole('button', { name: /Pause dispatch$/ }).click();
  await page.getByRole('button', { name: 'Run task simple', exact: true }).click();
  const accepted = page.getByRole('status').filter({ has: page.getByRole('link', { name: 'Run #1' }) });
  await expect(accepted).toHaveText('Run #1 · Queued');
  await expect(page).toHaveURL(/#tasks$/);
  await expect(page.getByRole('button', { name: 'Run task', exact: true })).toHaveCount(0);
  const runs = page.getByRole('table', { name: 'Queued and active runs' });
  await expect(runs.getByRole('link', { name: 'simple', exact: true })).toHaveCount(1);
  const run = await accepted.getByRole('link').getAttribute('href');
  expect(run).toMatch(/^#run\//);
  await expect(runs.getByRole('link', { name: /^View run / })).toHaveAttribute('href', run ?? '');
});

test('retry from Tasks after a lost response and reload returns the original run', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#tasks');
  const admissions = await loseFirstSubmissionResponse(page);
  const run = page.getByRole('button', { name: 'Run task simple', exact: true });
  const retry = page.getByRole('button', { name: 'Retry submission simple', exact: true });
  await run.press('Enter');
  await expect(retry).toBeEnabled();
  await page.reload();
  await retry.press('Enter');
  await expect(run).toBeEnabled();
  const firstRun = admissions[0].run_id;
  await expect(page.getByRole('status').getByRole('link', { name: 'Run #1' }))
    .toHaveAttribute('href', `#run/${firstRun}`);
  await expect(page).toHaveURL(/#tasks$/);
  expect(admissions).toEqual([
    { status: 'admitted', run_id: firstRun, run_number: '1' },
    { status: 'already_admitted', run_id: firstRun, run_number: '1' },
  ]);
  await page.getByRole('link', { name: 'Runs', exact: true }).click();
  const history = page.getByRole('table', { name: 'Run history' });
  await expect(history.getByRole('link', { name: 'simple', exact: true })).toHaveCount(1);
});

test('submit and cancel specific runs from Tasks', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#tasks');
  await page.getByRole('button', { name: /Pause dispatch$/ }).click();
  const runs = page.getByRole('table', { name: 'Queued and active runs' });

  async function submit() {
    await page.getByRole('button', { name: 'Configure and run hold', exact: true }).click();
    await page.getByLabel('name', { exact: true }).fill('sample');
    await page.getByRole('button', { name: 'Run task', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Configure and run hold', exact: true })).toBeEnabled();
    const accepted = page.getByRole('status').filter({ hasText: /^Run #\d+ · Queued$/ });
    await expect(accepted).toBeVisible();
    const run = await accepted.getByRole('link').getAttribute('href');
    expect(run).toMatch(/^#run\//);
    await expect(page).toHaveURL(/#tasks$/);
    return runs.getByRole('row').filter({ has: page.locator(`a[href="${run}"]`) });
  }

  const first = await submit();
  const second = await submit();
  await expect(first.getByRole('link', { name: 'View run #1' })).toBeVisible();
  await expect(second.getByRole('link', { name: 'View run #2' })).toBeVisible();
  await expect(runs.getByRole('row').filter({ hasText: 'Queued' })).toHaveCount(2);
  await first.getByRole('button', { name: /^Cancel run / }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Run #1 · Run cancelled.' })).toBeVisible();
  await expect(first).toHaveCount(0);
  await expect(second).toContainText('Queued');

  await page.getByRole('button', { name: /Resume dispatch$/ }).click();
  await expect(second).toContainText('Running');
  await second.getByRole('button', { name: /^Cancel run / }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Cancellation requested.' })).toBeVisible();
  await expect(page.getByText('No queued or active runs.')).toBeVisible();
  await expect(page).toHaveURL(/#tasks$/);
});
