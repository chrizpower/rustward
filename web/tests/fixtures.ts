import { test as base } from '@playwright/test';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';

export const test = base.extend<{ consoleUrl: string }>({
  consoleUrl: async ({}, use) => {
    const binary = process.env.RUSTWARD_WEB_BINARY;
    if (!binary) throw new Error('Run browser tests with just web-test.');
    const daemon = spawn(binary, ['web-preview'], { stdio: ['ignore', 'pipe', 'inherit'] });
    const exited = once(daemon, 'exit');
    const lines = createInterface({input: daemon.stdout});
    let timeout: ReturnType<typeof setTimeout> | undefined;
    try {
      const url = await Promise.race([
        once(lines, 'line').then(([line]) => {
          const match = /^Rustward preview: (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
          if (!match) throw new Error(line);
          return match[1];
        }),
        exited.then(([code]) => { throw new Error(`Preview exited with status ${code}`); }),
        new Promise<never>((_, reject) => { timeout = setTimeout(() => reject(new Error('Preview startup timed out')), 5000); }),
      ]);
      clearTimeout(timeout);
      await use(url);
    } finally {
      clearTimeout(timeout);
      lines.close();
      daemon.kill('SIGTERM');
      const force = setTimeout(() => daemon.kill('SIGKILL'), 3500);
      await exited;
      clearTimeout(force);
    }
  },
});
