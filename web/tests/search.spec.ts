import { expect } from '@playwright/test';
import type { ApiRequest } from '../src/api';
import { test } from './fixtures';
import { pageRequest, readFilters } from '../src/search';

test('list refresh preserves the page and focus until the user accepts new rows', async ({ page, consoleUrl }) => {
  const tasks = Array.from({ length: 28 }, (_, index) => ({
    id: `task-${index + 10}`,
    label: `Task ${index + 10}`,
    has_inputs: true,
  }));
  let fail = false;
  await page.route('**/api', route => {
    const data = route.request().postDataJSON() as ApiRequest;
    if (data.operation !== 'tasks') return route.continue();
    if (fail) return route.fulfill({ json: { error: 'TasksUnavailable' } });
    const { offset, limit } = data.page!;
    const items = tasks.slice(offset, offset + limit).map(task => ({ ...task, schedules: { count: 0 } }));
    return route.fulfill({ json: { ok: { items, total: tasks.length } } });
  });
  await page.goto(consoleUrl);
  await page.getByRole('button', { name: 'Next' }).click();
  const last = page.getByRole('link', { name: 'Task 37', exact: true });
  await last.focus();
  fail = true;
  await expect(page.getByText('Could not refresh. TasksUnavailable')).toBeVisible();
  await expect(last).toBeFocused();

  tasks.unshift({ id: 'task-00', label: 'New task', has_inputs: false });
  fail = false;
  const refresh = page.getByRole('button', { name: 'Show updated results' });
  await expect(refresh).toBeVisible();
  await expect(last).toBeFocused();
  await refresh.click();
  await expect(page.getByText('26–29 of 29')).toBeVisible();
  await page.getByRole('button', { name: 'Previous' }).click();
  await expect(page.getByRole('link', { name: 'New task', exact: true })).toBeVisible();
  await expect(page.getByText('Could not refresh. TasksUnavailable')).toHaveCount(0);
});

test('run filters and exact lookup work across retained history', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl);
  await page.getByRole('button', { name: /Pause dispatch$/ }).click();
  const refs = await page.evaluate(async () => {
    async function api(body: object) {
      const response = await fetch('/api', {
        method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Rustward-CSRF': '1' },
        body: JSON.stringify(body),
      });
      const result = await response.json();
      if (!result.ok) throw Error(result.error);
      return result.ok;
    }
    const runs = [];
    for (let index = 0; index < 26; index++) {
      const { key } = await api({ operation: 'control', request: { command: 'issue_key' } });
      runs.push(await api({ operation: 'submit', key, task_id: 'simple', inputs: {} }));
    }
    return runs;
  });
  await page.goto(consoleUrl + '/#runs?task=simple');
  await expect(page.getByText('1–25 of 26')).toBeVisible();
  const first = page.getByRole('link', { name: 'View run #1', exact: true });
  await expect(first).toHaveCount(0);
  await page.getByRole('spinbutton', { name: /Page.*of 2/ }).fill('2');
  await page.getByRole('spinbutton').press('Enter');
  await expect(first).toBeVisible();
  await first.click();
  await expect(page.getByRole('heading', { name: 'Run #1' })).toBeVisible();
  await page.goBack();
  await expect(page.getByText('26–26 of 26')).toBeVisible();
  await page.getByLabel('Rows per page').selectOption('50');
  await expect(page.getByText('1–26 of 26')).toBeVisible();
  const frame = page.getByRole('region', { name: 'Run history' });
  await first.click();
  await expect(page.getByRole('heading', { name: 'Run #1' })).toBeVisible();
  await page.goBack();
  await expect.poll(() => frame.evaluate(node => node.scrollTop)).toBeGreaterThan(0);
  await page.getByRole('button', { name: 'Failed' }).click();
  await expect(page.getByText(/No matches/)).toBeVisible();
  await page.getByLabel('Latest event date').selectOption('custom');
  await page.getByLabel('From', { exact: true }).fill('1999-01-01');
  await page.getByLabel('Through').fill('1999-01-02');
  const lookup = page.getByRole('searchbox');
  await lookup.fill('#1');
  await expect(first).toBeVisible();
  await lookup.fill(refs[1].run_id);
  await lookup.press('Enter');
  await expect(page).toHaveURL(consoleUrl + '/#run/' + refs[1].run_id);
});

test('search, sort and filter schedules on a bookmarked page', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#schedules');
  const search = page.getByRole('searchbox');
  await search.fill('absent');
  await expect(page.getByText(/No matches/)).toBeVisible();
  await search.fill('ORDINARY');
  const schedule = page.getByRole('link', { name: 'example', exact: true });
  await expect(schedule).toBeVisible();
  await page.getByRole('button', { name: 'Next due', exact: true }).click();
  await expect(page.getByRole('columnheader', { name: 'Next due' })).toHaveAttribute('aria-sort', 'ascending');
  await page.getByRole('button', { name: 'Paused', exact: true }).click();
  await expect(page.getByText(/No matches/)).toBeVisible();
  await page.reload();
  await expect(search).toHaveValue('ORDINARY');
  await expect(page.getByRole('button', { name: 'Paused', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: 'Clear filters' }).click();
  await expect(schedule).toBeVisible();
  await expect(page).toHaveURL(consoleUrl + '/#schedules');
});

test('date range includes the full last local day and rejects a reversed range', () => {
  const fields = readFilters('runs', new URLSearchParams('range=custom&start=2025-03-09&end=2025-03-09'));
  const range = pageRequest('runs', fields);
  expect(range.from_ms).toBe(+new Date(2025, 2, 9));
  expect(range.until_ms).toBe(+new Date(2025, 2, 10));
  expect(() => pageRequest('runs', { ...fields, end: '2025-03-08' })).toThrow(/end date/);
});

test('an unavailable email link offers a way back to retained history', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#run/' + 'f'.repeat(64));
  await expect(page.getByRole('heading', { name: 'Run unavailable' })).toBeVisible();
  await page.getByRole('link', { name: 'Search run history' }).click();
  await expect(page.getByText('No runs yet.')).toBeVisible();
});
