import { expect } from '@playwright/test';
import { test } from './fixtures';
import type { ApiRequest, ApiResponse, ServiceStatus } from '../src/api';

test('a packaged version links to its source commit', async ({ page, consoleUrl }) => {
  const commit = 'd3188d2fbfba09b802b9a80fa50040b90a128e91';
  const version = `0.1.0-dev.g${commit}`;
  await page.route('**/api', async route => {
    const request: ApiRequest = route.request().postDataJSON();
    if (request.operation !== 'control' || request.request.command !== 'service_status') {
      return route.continue();
    }
    const response = await route.fetch();
    const reply: ApiResponse<ServiceStatus> = await response.json();
    if ('ok' in reply) reply.ok.version = version;
    await route.fulfill({ response, json: reply });
  });
  await page.goto(consoleUrl);
  await expect(page.getByRole('contentinfo').getByRole('link', { name: version })).toHaveAttribute(
    'href', `https://github.com/chrizpower/rustward/commit/${commit}`,
  );
});
