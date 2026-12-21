import { expect, test, type Page } from '@playwright/test';

// The code editor: a long line scrolls the editor and not the textarea, the colored view stays
// under the text, and the editor opens in full screen.
async function openImport(page: Page): Promise<void> {
	await page.goto('/sign-in');
	await page.locator('#signin-username').fill('admin');
	await page.locator('#signin-password').fill('secret');
	await page.getByRole('button', { name: 'Sign in', exact: true }).click();
	await expect(page.getByRole('navigation', { name: 'Primary navigation' })).toBeVisible();
	await page
		.getByRole('navigation', { name: 'Primary navigation' })
		.getByRole('link', { name: 'Profiles', exact: true })
		.click();
	await page.getByRole('button', { name: 'Import' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Import profile' })).toBeVisible();
}

const LONG = `name: ${'x'.repeat(400)} # end`;

test('a long line scrolls the editor box and keeps the view aligned', async ({ page }) => {
	await openImport(page);
	const textarea = page.locator('#import-yaml');
	await textarea.fill(`format: restichub/profile/v1\n${LONG}\nport: 5432\n`);
	await textarea.press('ControlOrMeta+End');
	await textarea.press('ArrowUp');
	await textarea.press('ArrowUp');
	await textarea.press('End');

	const box = page.locator('.code').first();
	const metrics = await box.evaluate((element) => {
		const area = element.querySelector('textarea')!;
		const view = element.querySelector('.code__view')!;
		const a = area.getBoundingClientRect();
		const v = view.getBoundingClientRect();
		return {
			overflow: element.scrollWidth > element.clientWidth,
			scrolled: element.scrollLeft > 0,
			ownScroll: area.scrollLeft + area.scrollTop,
			same: a.left === v.left && a.top === v.top && a.width === v.width && a.height === v.height
		};
	});
	await box.screenshot({ path: test.info().outputPath('editor.png') });
	expect(metrics).toEqual({ overflow: true, scrolled: true, ownScroll: 0, same: true });
	await expect(box.locator('.tok--key').first()).toHaveText('format');
	await expect(box.locator('.tok--comment')).toHaveText('# end');
});

test('the editor opens in full screen and closes again', async ({ page }) => {
	await openImport(page);
	await page.getByRole('button', { name: 'Full screen' }).click();
	await expect
		.poll(() => page.evaluate(() => document.fullscreenElement?.classList.contains('code-shell')))
		.toBe(true);
	await page.getByRole('button', { name: 'Exit full screen' }).click();
	await expect.poll(() => page.evaluate(() => document.fullscreenElement)).toBeNull();
	await expect(page.getByRole('button', { name: 'Full screen' })).toBeVisible();
});
