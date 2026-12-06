import { test, expect } from './fixtures';

// New (React) PR experience header, as served at /pull/N and /pull/N/changes.
// The classic `.markdown-title` class is present, but we also anchor on the
// stable h1[data-component="PH_Title"].
const HEADER = `
<div class="prc-PageHeader-TitleArea-2n2J0" data-component="TitleArea">
  <div class="PullRequestHeader-module__titleWithAction__ODY5f">
    <h1 class="prc-PageHeader-Title-p0Mgh PullRequestHeader-module__inlineTitle__czbud"
        data-component="PH_Title">
      <span class="f1 text-normal markdown-title prc-Text-Text-9mHv3" data-component="Text">Add idempotency for standalone activity operator requests</span>
      <span class="sr-only"> - #11350</span>
    </h1>
  </div>
</div>`;

const PAGE = `<!doctype html><html><head><title>PR</title></head><body>${HEADER}</body></html>`;

const TASK = JSON.stringify({
  name: 'temporal:fredtzeng/saa-req-id-op',
  kind: 'task',
  home_project: 'temporal',
  pr_branch: 'fredtzeng/saa-req-id-op',
});

test.describe('new PR UI', () => {
  for (const path of ['/pull/11350', '/pull/11350/changes']) {
    test(`buttons inject on temporalio/temporal${path}`, async ({ context }) => {
      const page = await context.newPage();
      await page.route(`https://github.com/temporalio/temporal${path}`, (r) =>
        r.fulfill({ contentType: 'text/html', body: PAGE })
      );
      await page.route('http://localhost:7117/**', (r) => {
        const url = new URL(r.request().url());
        if (url.pathname === '/project/describe') {
          return r.fulfill({ contentType: 'application/json', body: TASK });
        }
        return r.fulfill({ contentType: 'application/json', body: '{}' });
      });

      await page.goto(`https://github.com/temporalio/temporal${path}`);

      const buttons = page.locator('.wormhole-buttons');
      await expect(buttons).toBeVisible({ timeout: 10000 });
      await expect(buttons.locator('.wormhole-btn-terminal')).toBeVisible();
    });
  }

  test('buttons still appear when the PR has no task yet (create-on-demand)', async ({ context }) => {
    const page = await context.newPage();
    await page.route('https://github.com/temporalio/temporal/pull/11191', (r) =>
      r.fulfill({ contentType: 'text/html', body: PAGE })
    );
    await page.route('http://localhost:7117/**', (r) =>
      r.fulfill({ contentType: 'application/json', body: '{}' })
    );

    await page.goto('https://github.com/temporalio/temporal/pull/11191');

    const buttons = page.locator('.wormhole-buttons');
    await expect(buttons).toBeVisible({ timeout: 10000 });
    await expect(buttons.locator('.wormhole-btn-terminal')).toBeVisible();
  });

  const UPDATED_HEADER = `
<div class="prc-PageHeader-TitleArea-2n2J0" data-component="TitleArea" data-size-variant="medium">
  <div class="titleWithAction__ouGvRe">
    <h1 class="lh-condensed inlineTitle__2vo_uR prc-Heading-Heading-MtWFE" data-component="Heading">
      <span class="f1 text-normal markdownTitle__jQX53G prc-Text-Text-9mHv3" data-component="Text">Fix rg json utf8 panic</span>
      <span class="sr-only"> - #2374</span>
    </h1>
    <span class="titleSuffix__ZhvAF5">
      <span aria-hidden="true" class="pl-2 fgColor-muted f1-light lh-condensed">#2374</span>
    </span>
  </div>
</div>`;

  const TIMELINE_COMMIT = `
<div id="timeline">
  <code>
    <a class="Link--secondary markdown-title" href="/dandavison/delta/pull/2374/commits/cf3b9c19">Add failing test</a>
  </code>
</div>`;

  test('buttons inject in PR header when h1 uses data-component="Heading"', async ({ context }) => {
    const page = await context.newPage();
    const html = `<!doctype html><html><head><title>PR</title></head><body>${UPDATED_HEADER}</body></html>`;
    await page.route('https://github.com/dandavison/delta/pull/2374', (r) =>
      r.fulfill({ contentType: 'text/html', body: html })
    );
    await page.route('http://localhost:7117/**', (r) =>
      r.fulfill({ contentType: 'application/json', body: '{}' })
    );

    await page.goto('https://github.com/dandavison/delta/pull/2374');

    const headerButtons = page.locator('[data-component="TitleArea"] h1 .wormhole-buttons');
    await expect(headerButtons).toBeVisible({ timeout: 10000 });
    await expect(headerButtons.locator('.wormhole-btn-terminal')).toBeVisible();
  });

  test('buttons inject in PR header rather than a timeline .markdown-title link', async ({ context }) => {
    const page = await context.newPage();
    const html = `<!doctype html><html><head><title>PR</title></head><body>${UPDATED_HEADER}${TIMELINE_COMMIT}</body></html>`;
    await page.route('https://github.com/dandavison/delta/pull/2374', (r) =>
      r.fulfill({ contentType: 'text/html', body: html })
    );
    await page.route('http://localhost:7117/**', (r) =>
      r.fulfill({ contentType: 'application/json', body: '{}' })
    );

    await page.goto('https://github.com/dandavison/delta/pull/2374');

    const headerButtons = page.locator('[data-component="TitleArea"] h1 .wormhole-buttons');
    await expect(headerButtons).toBeVisible({ timeout: 10000 });
    await expect(headerButtons.locator('.wormhole-btn-terminal')).toBeVisible();
    await expect(page.locator('#timeline .wormhole-buttons')).toHaveCount(0);
  });

  test('delta button appears next to terminal button on PR pages and opens PR in delta', async ({ context }) => {
    const page = await context.newPage();
    let terminalRunUrl: URL | null = null;

    await page.route('https://github.com/temporalio/temporal/pull/11350', (r) =>
      r.fulfill({ contentType: 'text/html', body: PAGE })
    );
    await page.route('http://localhost:7117/**', (r) => {
      const url = new URL(r.request().url());
      if (url.pathname === '/project/describe') {
        return r.fulfill({ contentType: 'application/json', body: TASK });
      }
      if (url.pathname === '/terminal/run' && r.request().method() === 'POST') {
        terminalRunUrl = url;
        return r.fulfill({ contentType: 'application/json', body: '{}' });
      }
      return r.fulfill({ status: 404, body: '' });
    });

    await page.goto('https://github.com/temporalio/temporal/pull/11350');

    const buttons = page.locator('.wormhole-buttons');
    await expect(buttons).toBeVisible({ timeout: 10000 });
    await expect(buttons.locator('.wormhole-btn-terminal')).toBeVisible();
    const deltaBtn = buttons.locator('.wormhole-btn-delta');
    await expect(deltaBtn).toBeVisible();
    await expect(deltaBtn.locator('svg')).toBeVisible();

    await deltaBtn.click();

    await expect.poll(() => terminalRunUrl, { timeout: 5000 }).not.toBeNull();
    expect(terminalRunUrl!.searchParams.get('project')).toBe('temporal:fredtzeng/saa-req-id-op');
    expect(terminalRunUrl!.searchParams.get('cmd')).toBe('delta tui -k RR');
    expect(terminalRunUrl!.searchParams.get('reuse')).toBe('delta');
  });

  test('delta button shows a spinner while working and focuses tmux early when creating a task', async ({ context }) => {
    const page = await context.newPage();
    let focusUrl: URL | null = null;
    let releaseCreate!: () => void;
    const createGate = new Promise<void>((resolve) => { releaseCreate = resolve; });

    await page.route('https://github.com/temporalio/temporal/pull/11350', (r) =>
      r.fulfill({ contentType: 'text/html', body: PAGE })
    );
    await page.route('http://localhost:7117/**', async (r) => {
      const url = new URL(r.request().url());
      if (url.pathname === '/project/describe') {
        return r.fulfill({ contentType: 'application/json', body: '{}' });
      }
      if (url.pathname === '/terminal/focus' && r.request().method() === 'POST') {
        focusUrl = url;
        return r.fulfill({ contentType: 'application/json', body: '{}' });
      }
      if (url.pathname === '/project/create-from-github-ref') {
        await createGate;
        return r.fulfill({
          contentType: 'application/json',
          body: JSON.stringify({ created: 'temporal:pr-branch (created)' }),
        });
      }
      if (url.pathname === '/terminal/run' && r.request().method() === 'POST') {
        return r.fulfill({ contentType: 'application/json', body: '{}' });
      }
      return r.fulfill({ status: 404, body: '' });
    });

    await page.goto('https://github.com/temporalio/temporal/pull/11350');

    const deltaBtn = page.locator('.wormhole-buttons .wormhole-btn-delta');
    await expect(deltaBtn).toBeVisible({ timeout: 10000 });

    await deltaBtn.click();

    // Spinner is active and tmux is focused while create-from-github-ref is still in flight.
    await expect(deltaBtn).toHaveClass(/wormhole-btn-loading/);
    await expect(deltaBtn).toBeDisabled();
    await expect.poll(() => focusUrl, { timeout: 5000 }).not.toBeNull();
    expect(focusUrl!.searchParams.get('message')).toContain('11350');

    releaseCreate();

    await expect(deltaBtn).not.toHaveClass(/wormhole-btn-loading/, { timeout: 5000 });
    await expect(deltaBtn).toBeEnabled();
  });

  test('delta button does not appear on non-PR repo pages', async ({ context }) => {
    const page = await context.newPage();
    const repoTask = JSON.stringify({ name: 'temporal', kind: 'project' });
    await page.route('https://github.com/temporalio/temporal', (r) =>
      r.fulfill({ contentType: 'text/html', body: PAGE })
    );
    await page.route('http://localhost:7117/**', (r) => {
      const url = new URL(r.request().url());
      if (url.pathname === '/project/describe') {
        return r.fulfill({ contentType: 'application/json', body: repoTask });
      }
      return r.fulfill({ contentType: 'application/json', body: '{}' });
    });

    await page.goto('https://github.com/temporalio/temporal');

    const buttons = page.locator('.wormhole-buttons');
    await expect(buttons).toBeVisible({ timeout: 10000 });
    await expect(buttons.locator('.wormhole-btn-terminal')).toBeVisible();
    await expect(buttons.locator('.wormhole-btn-delta')).toHaveCount(0);
  });
});
