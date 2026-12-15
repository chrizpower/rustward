import { expect } from '@playwright/test';
import { test } from './fixtures';

test('the theme switch aligns with the header and supports arrow keys', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl);
  const theme = page.getByRole('group', { name: 'Theme' });
  await theme.getByRole('radio', { name: 'System' }).press('ArrowRight');
  await expect(theme.getByRole('radio', { name: 'Dark' })).toBeChecked();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  await page.getByRole('link', { name: 'Runs', exact: true }).click();
  const chooseTask = page.getByRole('link', { name: 'Choose task', exact: true });
  const dispatch = page.getByRole('banner').getByRole('button', { name: /Pause dispatch$|Resume dispatch$/ });
  const scheduling = page.getByRole('banner').getByRole('button', { name: /Resume all schedules$/ });
  await expect(dispatch).toHaveAccessibleName(/Pause dispatch$/);
  for (const [width, choice, background, actionBackground, actionText] of [
    [1280, 'Dark', 'rgb(28, 34, 41)', 'rgb(175, 200, 229)', 'rgb(23, 39, 57)'],
    [320, 'Light', 'rgb(240, 243, 246)', 'rgb(52, 78, 109)', 'rgb(255, 255, 255)'],
  ] as const) {
    await page.setViewportSize({ width, height: 800 });
    await theme.getByRole('radio', { name: choice }).check();
    await expect(page.locator('html')).toHaveCSS('background-color', background);
    await expect(chooseTask).toHaveCSS('background-color', actionBackground);
    await expect(chooseTask).toHaveCSS('color', actionText);
    for (const control of [dispatch, scheduling]) {
      const effect = page.locator('#' + await control.getAttribute('aria-describedby'));
      await expect(effect).toBeVisible();
      await expect(effect).toHaveCSS('clip-path', 'none');
      expect((await effect.boundingBox())!.width).toBeGreaterThan(100);
    }
    await expect(dispatch).toHaveAccessibleDescription(/Active runs continue/);
    const rightGap = await theme.evaluate(select => {
      const header = select.closest('header')!;
      return header.getBoundingClientRect().right - select.getBoundingClientRect().right -
        parseFloat(getComputedStyle(header).paddingRight);
    });
    expect(Math.abs(rightGap)).toBeLessThan(1);
    expect((await dispatch.boundingBox())?.height).toBe((await theme.boundingBox())?.height);
    const box = await scheduling.boundingBox();
    expect(box?.height).toBe((await dispatch.boundingBox())?.height);
    expect(box?.y).toBe((await dispatch.boundingBox())?.y);
    await dispatch.click();
    await expect(dispatch).toHaveAccessibleName(/Resume dispatch$/);
    await expect(dispatch).toHaveAccessibleDescription(/no other block applies/);
    expect((await dispatch.boundingBox())?.height).toBe((await theme.boundingBox())?.height);
    await dispatch.click();
    await expect(dispatch).toHaveAccessibleName(/Pause dispatch$/);
  }
});

test('the header controls stay aligned when the scheduling label wraps', async ({ page, consoleUrl }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await page.goto(consoleUrl);
  const header = page.getByRole('banner');
  const scheduling = header.getByRole('button', { name: /Resume all schedules$/ });
  await expect(scheduling).toBeVisible();
  await scheduling.evaluate(button => {
    button.style.letterSpacing = '.12em';
    button.style.wordSpacing = '.16em';
  });

  const box = (await scheduling.boundingBox())!;
  expect(box.height).toBeGreaterThan(38);
  const dispatch = (await header.getByRole('button', { name: /Pause dispatch$/ }).boundingBox())!;
  expect(dispatch.height).toBe(box.height);
  expect(dispatch.y).toBe(box.y);
  expect((await header.getByRole('group', { name: 'Theme' }).boundingBox())?.height).toBe(box.height);
});
