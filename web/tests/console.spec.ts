import { expect, type Page, type Request } from '@playwright/test';
import { loseFirstSubmissionResponse, test } from './fixtures';
import type { ApiRequest, ApiResponse } from '../src/api';

async function task(page: Page, url: string, label: string) {
  await page.goto(url);
  await page.getByRole('link', {name: label, exact: true}).click();
  await page.getByLabel('name', {exact: true}).fill('sample');
}

function apiRequest(request: Request): ApiRequest {
  return request.postDataJSON();
}

test('a lost response and page reload reuse the same admission', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Example task');
  await page.getByLabel('count', { exact: true }).clear();
  await page.getByLabel('mode', { exact: true }).selectOption('');
  const admissions = await loseFirstSubmissionResponse(page);
  await page.getByRole('button', {name: 'Run task'}).click();
  await expect(page.getByRole('button', {name: 'Retry submission'})).toBeVisible();
  const firstRun = admissions[0].run_id;
  await page.reload();
  await expect(page.getByLabel('name', {exact: true})).toHaveValue('sample');
  await expect(page.getByLabel('count', { exact: true })).toHaveValue('');
  await expect(page.getByLabel('mode', { exact: true })).toHaveValue('');
  await page.getByRole('button', {name: 'Retry submission'}).click();
  await expect(page).toHaveURL(new RegExp(`#run/${firstRun}$`));
  await page.getByRole('link', {name: 'Runs', exact: true}).click();
  const history = page.getByRole('table', { name: 'Run history' });
  await expect(history.getByRole('link', { name: 'View run #1', exact: true })).toHaveAttribute('href', `#run/${firstRun}`);
  await expect(history.getByRole('link', { name: 'ordinary', exact: true })).toHaveAttribute('href', '#task/ordinary');
});

test('the console reconnects to the same output and cancels the run', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Long task');
  await page.getByRole('button', {name: 'Run task'}).click();
  await expect(page.getByRole('region', { name: 'Standard output' })).toContainText('Program started');
  const toggle = page.getByRole('button', { name: /Standard error.*1 line/ });
  const error = page.getByRole('region', { name: 'Standard error' });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(error).toBeHidden();
  await toggle.press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(error).toContainText('Synthetic diagnostic');
  await toggle.press('Space');
  await expect(error).toBeHidden();
  const run = page.url();
  await page.reload();
  await expect(page).toHaveURL(run);
  await expect(page.getByRole('region', { name: 'Standard output' })).toContainText('Program started');
  await page.getByRole('button', {name: 'Cancel run'}).click();
  await expect(page.getByText('Completed · Cancellation')).toBeVisible();
});

test('run history and the queue update in place', async ({ context, page, consoleUrl }) => {
  const administrator = await context.newPage();
  await administrator.goto(consoleUrl + '/#runs/queued');
  await expect(administrator).toHaveURL(/#queue$/);
  await expect(administrator.getByRole('link', { name: 'Queue', exact: true }))
    .toHaveAttribute('aria-current', 'page');
  await administrator.getByRole('button', { name: /Pause dispatch$/ }).click();
  await expect(administrator.getByRole('button', { name: /Resume dispatch$/ })).toBeVisible();
  await task(administrator, consoleUrl, 'Long task');
  await page.goto(consoleUrl + '/#runs');
  await expect(page.getByText('No runs yet.')).toBeVisible();
  const queue = page.getByRole('link', { name: 'Queue', exact: true });
  await queue.focus();

  await administrator.getByRole('button', { name: 'Run task' }).click();
  const row = page.getByRole('row').filter({ hasText: 'hold' });
  await expect(row).toContainText('Queued');
  await expect(queue).toBeFocused();
  await queue.press('Enter');
  await expect(page).toHaveURL(/#queue$/);
  await expect(queue).toHaveAttribute('aria-current', 'page');
  await expect(row).toContainText('Queued');
  await page.getByRole('button', { name: /Resume dispatch$/ }).click();
  await expect(page.getByText('No queued runs.')).toBeVisible();
  await page.getByRole('link', { name: 'Runs', exact: true }).click();
  await expect(row).toContainText('Running');

  await administrator.getByRole('button', { name: 'Cancel run' }).click();
  await expect(row).toContainText('Completed · Cancellation');
});

test('list refresh keeps loaded pages and retries after a failed request', async ({ page, consoleUrl }) => {
  const tasks = Array.from({ length: 24 }, (_, index) => ({
    id: `task-${index + 10}`,
    label: `Task ${index + 10}`,
    has_inputs: true,
  }));
  let fail = false;
  await page.route('**/api', route => {
    const data = apiRequest(route.request());
    if (data.operation !== 'tasks') return route.continue();
    if (fail) return route.fulfill({ json: { error: 'TasksUnavailable' } });
    const after = data.after ?? '';
    return route.fulfill({ json: { ok: tasks.filter(task => task.id > after).slice(0, 20).map(task => ({ ...task, schedules: { count: 0 } })) } });
  });
  await page.goto(consoleUrl);
  await page.getByRole('button', { name: 'Show more' }).click();
  const last = page.getByRole('link', { name: 'Task 33', exact: true });
  await last.focus();
  fail = true;
  await expect(page.getByText('Could not refresh. TasksUnavailable')).toBeVisible();
  await expect(last).toBeFocused();

  tasks.unshift({ id: 'task-00', label: 'New task', has_inputs: false });
  fail = false;
  await expect(page.getByRole('link', { name: 'New task', exact: true })).toBeVisible();
  await expect(last).toBeFocused();
  await expect(page.getByText('Could not refresh. TasksUnavailable')).toHaveCount(0);
});

test('form validation and request protection reject invalid submissions', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Example task');
  await page.getByLabel('name', {exact: true}).clear();
  await page.getByRole('button', {name: 'Run task'}).click();
  await expect(page).toHaveURL(/#task\/ordinary$/);
  const summary = page.getByRole('group', { name: 'Correct the task inputs' });
  await expect(summary).toBeFocused();
  await summary.getByRole('link', { name: 'name. Enter a value.' }).press('Enter');
  await expect(page.getByLabel('name', { exact: true })).toBeFocused();
  expect(await page.getByLabel('name', {exact: true}).evaluate((node: HTMLInputElement) => node.validity.valueMissing)).toBe(true);
  await page.getByLabel('name', {exact: true}).fill('sample');
  await page.route('**/api', route => {
    const data = apiRequest(route.request());
    if (data.operation === 'submit') data.inputs.mode = {type: 'string', value: 'unlisted'};
    return route.continue({postData: JSON.stringify(data)});
  });
  await page.getByRole('button', {name: 'Run task'}).click();
  await expect(summary.getByRole('link', { name: 'mode. Select one of the available values.' })).toBeVisible();
  await expect(page.getByLabel('mode', { exact: true })).toHaveAttribute('aria-invalid', 'true');
  await expect(page.getByLabel('name', { exact: true })).toHaveValue('sample');
  const rejected = await page.evaluate(async () => (await fetch('/api', {
    method: 'POST', headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({operation: 'control', request: {command: 'pause'}}),
  })).status);
  expect(rejected).toBe(403);
  await page.getByRole('link', {name: 'Runs', exact: true}).click();
  await expect(page.getByText('No runs yet.')).toBeVisible();
});

test('output is text and acknowledging a review releases the successor', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Run interruption example');
  await page.getByRole('button', {name: 'Run task'}).click();
  await expect(page.getByRole('region', { name: 'Standard output' })).toContainText('<img src=x onerror=alert(1)>');
  await expect(page.getByRole('region', { name: 'Standard output' }).locator('img')).toHaveCount(0);
  await expect(page.getByText('Completed · Interruption · Review required')).toBeVisible();
  await task(page, consoleUrl, 'Example task');
  await page.getByRole('button', {name: 'Run task'}).click();
  await expect(page.getByText('Queued', {exact: true})).toBeVisible();
  await expect(page.locator('#service')).toContainText(/Dispatch blocked.*Review required/);
  const successor = page.url();
  await page.getByRole('link', {name: 'Review', exact: true}).click();
  await page.getByLabel('Checks, remaining uncertainty, and reason to resume').fill('Synthetic cleanup checked. Resume the preview.');
  await page.getByRole('button', {name: 'Acknowledge review'}).click();
  await expect(page.getByText('No pending reviews.')).toBeVisible();
  await page.goto(successor);
  await expect(page.getByText('Completed · Success')).toBeVisible();
});

test('schedule details refresh and schedule and dispatch pauses are independent', async ({ context, page, consoleUrl }) => {
  await page.goto(consoleUrl);
  await page.getByRole('link', {name: 'Schedules', exact: true}).click();
  await page.getByRole('button', {name: 'Resume all schedules'}).click();
  await expect(page.getByRole('table', { name: 'Schedules' }).locator('td:last-child time')).toHaveAttribute('title', / UTC$/);
  await expect(page.getByRole('link', { name: 'ordinary', exact: true })).toHaveAttribute('href', '#task/ordinary');
  await page.getByRole('link', {name: 'example', exact: true}).click();
  await expect(page.getByText(/First installation/)).toBeVisible();
  await page.getByRole('button', {name: 'Pause schedule', exact: true}).click();
  await expect(page.getByRole('button', {name: 'Resume schedule', exact: true})).toBeVisible();
  await expect(page.getByRole('button', { name: 'Dispatch on. Pause dispatch', exact: true })).toBeVisible();

  const administrator = await context.newPage();
  await administrator.goto(consoleUrl + '/#schedules');
  await administrator.getByRole('button', {name: 'Pause all schedules'}).click();
  await expect(page.getByText('All schedules paused', {exact: true})).toBeVisible();
  await expect(page.getByRole('button', { name: 'Dispatch on. Pause dispatch', exact: true })).toBeVisible();
});

test('the form preserves signed 64-bit integer input', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Example task');
  await page.getByLabel('count', {exact: true}).fill('9223372036854775807');
  const submitted = page.waitForRequest(request => request.url().endsWith('/api') && apiRequest(request).operation === 'submit');
  await page.getByRole('button', {name: 'Run task'}).click();
  const data = apiRequest(await submitted);
  if (data.operation !== 'submit') throw new Error('Expected a submission request.');
  expect(data.inputs.count).toEqual({type: 'integer', value: '9223372036854775807'});
  await expect(page.getByText('Completed · Success')).toBeVisible();
  await page.getByText('Submitted inputs', { exact: true }).click();
  await expect(page.locator('details pre')).toContainText('9223372036854775807');
});

test('completed output shows when capture was truncated', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Output truncation example');
  await page.getByRole('button', {name: 'Run task'}).click();
  await expect(page.getByText('Completed · Success')).toBeVisible();
  await expect(page.getByRole('note', { name: 'Standard output status' })).toHaveText('Output truncated');
  await expect(page.getByRole('region', { name: 'Standard output' })).toContainText('Program started');
});

test('keyboard submission respects dispatch pause and shows the run in Queue', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Example task');
  const pause = page.getByRole('banner').getByRole('button', { name: /Pause dispatch$/ });
  await expect(pause).toBeEnabled();
  await expect(pause.locator('[aria-hidden="true"]')).toHaveText('Ⅱ');
  await pause.press('Enter');
  await expect(page.getByRole('button', { name: 'Dispatch paused. Resume dispatch', exact: true })).toBeFocused();
  await expect(page.getByLabel('name', { exact: true })).toHaveValue('sample');
  await page.getByLabel('name', { exact: true }).press('Enter');
  await expect(page.getByText('Queued', { exact: true })).toBeVisible();
  const run = page.url();

  const queue = page.getByRole('link', { name: 'Queue', exact: true });
  await queue.press('Enter');
  await expect(queue).toHaveAttribute('aria-current', 'page');
  await expect(page.getByRole('heading', { name: 'Queue', exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'ordinary', exact: true })).toHaveCount(1);
  await expect(page.getByText('Runtime: synthetic', { exact: true })).toBeVisible();

  for (const theme of ['Light', 'Dark']) {
    await page.getByRole('radio', { name: theme }).check();
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme.toLowerCase());
    const resume = page.getByRole('banner').getByRole('button', { name: /Resume dispatch$/ });
    await expect(resume.locator('[aria-hidden="true"]')).toHaveText('▶');
    await expect(page.getByText('Queued runs will wait.', { exact: false })).toBeVisible();
    const table = page.getByRole('table', { name: 'Queued runs' });
    await expect(table.getByText('Queued', { exact: true })).toBeVisible();
    await expect(table.getByText('Admitted', { exact: true })).toBeVisible();
    await expect(table.locator('time')).toHaveAttribute('title', / UTC$/);
    await table.getByRole('link', { name: /^View run / }).press('Enter');
    await expect(page).toHaveURL(run);
    await page.getByText('Submitted inputs', { exact: true }).click();
    await expect(page.locator('details pre').getByText(/"name":\s*"sample"/)).toBeVisible();
    await page.goBack();
  }
  await page.reload();
  await expect(page.getByRole('radio', { name: 'Dark' })).toBeChecked();

  await page.getByRole('button', { name: /Resume dispatch$/ }).press('Enter');
  await expect(pause.locator('[aria-hidden="true"]')).toHaveText('Ⅱ');
  await page.goto(run);
  await expect(page.getByText('Completed · Success')).toBeVisible();
});

test('a failed output poll reports the error and retries', async ({ page, consoleUrl }) => {
  await task(page, consoleUrl, 'Long task');
  let failed = false;
  await page.route('**/api', async route => {
    if (apiRequest(route.request()).operation === 'output' && !failed) {
      failed = true;
      return route.fulfill({ json: { error: 'OutputUnavailable' } });
    }
    await route.continue();
  });
  await page.getByRole('button', { name: 'Run task' }).click();
  await expect(page.getByRole('alert')).toHaveText('OutputUnavailable');
  await expect(page.getByRole('region', { name: 'Standard output' })).toContainText('Program started');
  await page.getByRole('button', { name: 'Cancel run' }).click();
  await expect(page.getByRole('alert')).toBeEmpty();
  await expect(page.getByText('Completed · Cancellation')).toBeVisible();
});

test('the footer shows the version reported by the service', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl);
  const version = await page.evaluate(async () => {
    const response = await fetch('/api', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Rustward-CSRF': '1' },
      body: JSON.stringify({ operation: 'control', request: { command: 'service_status' } }),
    });
    const result = await response.json() as ApiResponse<{ version: string }>;
    if ('error' in result) throw new Error(result.error);
    return result.ok.version;
  });
  expect(version).toMatch(/^\d+\.\d+\.\d+-/);
  const footer = page.getByRole('contentinfo');
  await expect(footer).toHaveText(`Version ${version}`);
  await expect(page.getByRole('banner')).not.toContainText(`Version ${version}`);
  for (const theme of ['Light', 'Dark']) {
    await page.getByRole('radio', { name: theme }).check();
    await expect(footer).toBeVisible();
  }
});

for (const theme of ['light', 'dark'] as const) {
  test(`all console views fit a narrow screen in ${theme} mode`, async ({ page, consoleUrl }) => {
    await page.setViewportSize({ width: 320, height: 800 });
    await page.emulateMedia({ colorScheme: theme });
    await page.goto(consoleUrl);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await page.keyboard.press('Tab');
    await expect(page.getByRole('link', { name: 'Skip to content' })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('main')).toBeFocused();

    async function checkView(heading: string) {
      await expect(page.getByRole('heading', { level: 1, name: heading, exact: true })).toBeVisible();
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
    }

    await checkView('Tasks');
    await page.getByRole('link', { name: 'Run interruption example', exact: true }).press('Enter');
    await checkView('Run interruption example');
    await page.getByLabel('name', { exact: true }).fill('screen review');
    await page.getByRole('button', { name: 'Run task', exact: true }).press('Enter');
    await expect(page.getByText('Completed · Interruption · Review required')).toBeVisible();
    await checkView('Run #1');
    await page.getByRole('searchbox', { name: 'Find in output' }).fill('task');
    await expect(page.getByRole('button', { name: /Standard error.*1 line/ })).toHaveAttribute('aria-expanded', 'true');
    await expect(page.getByRole('region', { name: 'Standard output' })).toBeVisible();
    await expect(page.getByRole('region', { name: 'Standard error' })).toBeVisible();
    await checkView('Run #1');

    await page.getByRole('link', { name: 'Runs', exact: true }).press('Enter');
    await expect(page.getByRole('table', { name: 'Run history' }).getByText('Review required')).toBeVisible();
    await checkView('Runs');
    await page.getByRole('link', { name: 'Review', exact: true }).press('Enter');
    await checkView('Review external work');
    await page.getByText('Review evidence').click();
    await expect(page.locator('details time[title$=" UTC"]')).toHaveCount(2);
    await checkView('Review external work');
    await expect(page.getByRole('link', { name: 'View run #1' })).toBeVisible();
    await page.getByRole('button', { name: 'Acknowledge review' }).press('Enter');
    await expect(page.getByText('Enter a review note.')).toBeVisible();
    await expect(page.getByRole('textbox')).toBeFocused();
    await page.getByRole('textbox').fill('Reviewed the synthetic effect.');
    await page.getByRole('button', { name: 'Acknowledge review' }).press('Enter');
    await expect(page.getByText('Review acknowledged.', { exact: true })).toBeVisible();

    await page.getByRole('link', { name: 'Schedules', exact: true }).press('Enter');
    await expect(page.getByRole('table', { name: 'Schedules' })).toBeVisible();
    await checkView('Schedules');
    await page.getByRole('link', { name: 'example', exact: true }).press('Enter');
    await checkView('example');
    await expect(page.getByRole('button', { name: 'Pause schedule', exact: true }))
      .toHaveAccessibleDescription(/Queued runs can still start/);
    await expect(page.getByRole('banner').getByRole('button', { name: /Pause dispatch$/ })).toBeEnabled();
    await page.getByRole('link', { name: 'Queue', exact: true }).press('Enter');
    await checkView('Queue');
    await expect(page.getByRole('banner').getByRole('button', { name: /Pause dispatch$/ }))
      .toHaveAccessibleDescription(/Active runs continue/);
    await expect(page.getByRole('main').getByRole('button', { name: /dispatch/i })).toHaveCount(0);
  });
}
