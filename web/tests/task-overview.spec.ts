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

test('compact tasks link to the latest retained run and the task history', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#tasks');
  await page.getByRole('button', { name: /Pause dispatch$/ }).click();
  await expect(page.locator('.entry').filter({ hasText: 'Simple task' })).toContainText('No retained runs');
  const compact = page.getByRole('button', { name: 'Compact', exact: true });
  await compact.press('Enter');
  await expect(compact).toHaveAttribute('aria-pressed', 'true');
  const tasks = page.getByRole('table', { name: 'Tasks', exact: true });
  const simple = tasks.getByRole('row').filter({ hasText: 'Simple task' });
  await expect(simple).toContainText('No schedule');
  await simple.getByRole('button', { name: 'Run task simple' }).click();
  const run = simple.getByRole('link', { name: '#1', exact: true });
  await expect(simple).toContainText('Queued');
  const accepted = page.getByRole('link', { name: 'Run #1', exact: true });
  await expect(run).toHaveAttribute('href', await accepted.getAttribute('href') ?? '');
  await expect(simple.locator('time')).toHaveAttribute('title', / UTC$/);
  await page.getByRole('button', { name: 'Cancel run #1' }).click();
  await expect(simple).toContainText('Completed · Cancellation');
  await simple.getByRole('button', { name: 'Run task simple' }).click();
  await expect(simple.getByRole('link', { name: '#2', exact: true })).toBeVisible();
  await expect(run).toHaveCount(0);
  await simple.getByRole('link', { name: 'Run history for simple' }).press('Enter');
  await expect(page).toHaveURL(/#runs\?task=simple$/);
  const history = page.getByRole('table', { name: 'Run history' });
  await expect(history.getByRole('link', { name: 'simple', exact: true })).toHaveCount(2);
});

test('compact tasks preserve inputs during schedule changes', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#tasks');
  await page.getByRole('button', { name: 'Compact', exact: true }).click();
  const tasks = page.getByRole('table', { name: 'Tasks', exact: true });
  const example = tasks.getByRole('row').filter({ hasText: 'Example task' });
  await example.getByRole('button', { name: 'Configure and run ordinary' }).click();
  const name = tasks.getByLabel('name', { exact: true });
  await name.fill('sample');
  await expect(page.getByRole('searchbox')).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Detailed' })).toBeDisabled();
  await page.getByRole('button', { name: /Resume all schedules$/ }).click();
  await expect(example).toContainText('Next due');
  await example.getByRole('button', { name: '1 schedule active for ordinary' }).click();
  await example.getByRole('button', { name: 'Pause schedule example' }).click();
  await expect(example).toContainText('Schedule paused');
  await expect(name).toHaveValue('sample');
  await tasks.getByRole('button', { name: 'Run task', exact: true }).click();
  await expect(page.getByRole('link', { name: 'Run #1', exact: true })).toBeVisible();
  await expect(page.getByRole('searchbox')).toBeEnabled();
  await example.getByRole('link', { name: 'Example task', exact: true }).click();
  await expect(page.getByRole('link', { name: 'Run history', exact: true })).toHaveAttribute('href', '#runs?task=ordinary');
});

test('task links use nested IDs and distinguish cleanup from a final result', async ({ page, consoleUrl }) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.setViewportSize({ width: 320, height: 800 });
  await page.route('**/api', route => {
    const request = route.request().postDataJSON();
    if (request.operation !== 'tasks') return route.continue();
    const task = {
      id: 'backup/database', label: 'Database backup', has_inputs: false,
      schedules: { count: 0, enabled: 0, next_ms: null },
      last_run: {
        run_id: 'a'.repeat(64), run_number: '42', phase: 'cleaning_up', result: 'interruption',
        completed_ms: null, dispatched_ms: 60000, admitted_ms: 0, review_required: true,
      },
    };
    return route.fulfill({ json: { ok: { items: [task], total: 1 } } });
  });
  await page.goto(consoleUrl);
  const task = page.locator('.entry');
  await expect(task).toContainText('Cleaning up · Interruption');
  await expect(task).toContainText('Review required');
  await expect(task.locator('time')).toHaveAttribute('datetime', '1970-01-01T00:01:00.000Z');
  await expect(task.getByRole('link', { name: '#42' })).toHaveAttribute('href', '#run/' + 'a'.repeat(64));
  await expect(task.getByRole('link', { name: 'Run history for backup/database' }))
    .toHaveAttribute('href', '#runs?task=backup%2Fdatabase');
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  await page.getByRole('button', { name: 'Compact', exact: true }).click();
  const table = page.getByRole('table', { name: 'Tasks', exact: true });
  await expect(table).toContainText('Cleaning up · Interruption');
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
});
