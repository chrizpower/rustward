import { expect } from '@playwright/test';
import { test } from './fixtures';

test('the theme switch aligns with the header and supports arrow keys', async ({ page, consoleUrl }) => {
  await page.goto(consoleUrl);
  const theme = page.getByRole('group', { name: 'Theme' });
  await theme.getByRole('radio', { name: 'System' }).press('ArrowRight');
  await expect(theme.getByRole('radio', { name: 'Dark' })).toBeChecked();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  const dispatch = page.getByRole('banner').getByRole('button', { name: /Pause dispatch$|Resume dispatch$/ });
  await expect(dispatch).toHaveAccessibleName(/Pause dispatch$/);
  for (const [width, choice] of [[1280, 'Dark'], [320, 'Light']] as const) {
    await page.setViewportSize({ width, height: 800 });
    await theme.getByRole('radio', { name: choice }).check();
    const rightGap = await theme.evaluate(select => {
      const header = select.closest('header')!;
      return header.getBoundingClientRect().right - select.getBoundingClientRect().right -
        parseFloat(getComputedStyle(header).paddingRight);
    });
    expect(Math.abs(rightGap)).toBeLessThan(1);
    expect((await dispatch.boundingBox())?.height).toBe((await theme.boundingBox())?.height);
    await dispatch.click();
    await expect(dispatch).toHaveAccessibleName(/Resume dispatch$/);
    expect((await dispatch.boundingBox())?.height).toBe((await theme.boundingBox())?.height);
    await dispatch.click();
    await expect(dispatch).toHaveAccessibleName(/Pause dispatch$/);
  }
});
