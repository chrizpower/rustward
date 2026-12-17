import { expect } from '@playwright/test';
import { test } from './fixtures';

test('view a task definition and inspect its input reference', async ({ page, consoleUrl }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await page.goto(consoleUrl);
  await page.getByRole('link', { name: 'Example task', exact: true }).click();
  await expect(page).toHaveURL(/#task\/ordinary$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Example task' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Console' }).getByRole('link', { name: 'Tasks' }))
    .toHaveAttribute('aria-current', 'page');
  const execution = page.getByRole('region', { name: 'Execution' });
  await expect(execution).toContainText('Program');
  await expect(execution).toContainText('/synthetic/task');
  await expect(execution).toContainText('None configured');
  const timing = page.getByRole('region', { name: 'Timing' });
  await expect(timing).toContainText('1 hour');
  await expect(timing).toContainText('Grace period');
  await expect(timing).toContainText('30 seconds');
  await expect(timing.getByText('Default value')).toHaveCount(2);

  const argumentsSection = page.getByRole('region', { name: 'Arguments' });
  await expect(argumentsSection.getByRole('listitem')).toHaveText(['"ordinary"Literal', 'nameInput reference']);
  const reference = argumentsSection.getByRole('button', { name: 'name Input reference' });
  await reference.press('Enter');
  await expect(reference).toHaveAttribute('aria-expanded', 'true');
  await expect(argumentsSection.getByRole('heading', { name: 'Input name' })).toBeVisible();
  await expect(reference).toBeFocused();
  await reference.press('Enter');
  await expect(reference).toHaveAttribute('aria-expanded', 'false');

  const inputs = page.getByRole('table', { name: 'Inputs' });
  await expect(inputs.getByRole('columnheader', { name: 'Allowed values' })).toBeVisible();
  await expect(inputs.getByRole('row', { name: /mode.*String.*"fast".*"slow"/ })).toBeVisible();
  await expect(inputs.getByRole('row', { name: /enabled.*Boolean.*true.*Both values/ })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  await expect(page.getByLabel('name', { exact: true })).toBeVisible();
  const run = page.getByRole('button', { name: 'Run task', exact: true });
  await expect(run).toHaveCount(1);
  await expect(run).toHaveAttribute('type', 'submit');
  await page.getByLabel('name', { exact: true }).fill('retained sample');
  await run.click();
  await expect(page.getByRole('heading', { name: 'Run #1', exact: true })).toBeVisible();
  const snapshot = page.locator('details').filter({ hasText: 'Task snapshot' });
  await snapshot.getByText('Task snapshot', { exact: true }).click();
  await expect(snapshot.locator('pre')).toContainText('"executable": "/synthetic/task"');
  await expect(snapshot.locator('pre')).toContainText('"timeout_seconds": 3600');
  await expect(snapshot.locator('pre')).toContainText('"working_directory": "/synthetic"');
});

test('an old definition link redirects and reports a missing task', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl + '/#task-definition/missing');
  await expect(page).toHaveURL(/#task\/missing$/);
  await expect(page.getByRole('alert')).toHaveText('This task definition is unavailable.');
  await expect(page.getByRole('button', { name: 'Run task', exact: true })).toHaveCount(0);
});
