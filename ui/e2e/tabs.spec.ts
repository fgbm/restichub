import { expect, test, type Page } from '@playwright/test';
import { openTab } from './shell';

async function signIn(page: Page): Promise<void> {
	await page.goto('/sign-in');
	await page.locator('#signin-username').fill('admin');
	await page.locator('#signin-password').fill('secret');
	await page.getByRole('button', { name: 'Sign in', exact: true }).click();
	await expect(page.getByRole('navigation', { name: 'Primary navigation' })).toBeVisible();
}

// On classic scrollbars a 1px vertical overflow adds a scrollbar with arrows at the right edge.
for (const viewport of [
	{ width: 1920, height: 1080 },
	{ width: 1280, height: 800 }
]) {
	test(`the tab bar has no vertical scrollbar at ${viewport.width}x${viewport.height}`, async ({
		page
	}) => {
		await page.setViewportSize(viewport);
		await signIn(page);

		const nav = page.getByRole('navigation', { name: 'Primary navigation' });
		const fits = await nav.evaluate((element) => element.scrollHeight <= element.clientHeight);
		expect(fits).toBe(true);
	});
}

for (const width of [680, 375]) {
	test(`a narrow window moves the tabs that do not fit to the More menu at ${width} px`, async ({
		page
	}) => {
		await page.setViewportSize({ width, height: 800 });
		await signIn(page);

		const nav = page.getByRole('navigation', { name: 'Primary navigation' });
		const clipped = await nav.evaluate((element) => {
			const right = element.getBoundingClientRect().right;
			return [
				...element.querySelectorAll<HTMLElement>(':scope > a, :scope > span:not([aria-hidden])')
			]
				.filter((child) => child.offsetWidth > 0)
				.some((child) => child.getBoundingClientRect().right > right);
		});
		expect(clipped, 'a visible tab goes past the end of the row').toBe(false);

		const more = nav.getByRole('button', { name: 'More' });
		await expect(more).toBeVisible();
		await expect(nav.getByRole('link', { name: 'Audit', exact: true })).toBeHidden();

		await more.click();
		await page.getByRole('menuitem', { name: 'Audit' }).click();
		await expect(page).toHaveURL(/\/audit/);
		await expect(nav.getByRole('link', { name: 'Audit', exact: true })).toBeVisible();
	});
}

test('a narrow settings page shows one menu button for its sections', async ({ page }) => {
	await page.setViewportSize({ width: 680, height: 800 });
	await signIn(page);

	await openTab(page, 'Settings');
	const sections = page.getByRole('navigation', { name: 'Settings sections' });
	await expect(sections.getByRole('link', { name: 'Users' })).toBeHidden();

	await sections.getByRole('button').click();
	await page.getByRole('menuitemradio', { name: 'API tokens' }).click();
	await expect(page).toHaveURL(/\/settings\/access\/api-tokens/);
	await expect(sections.getByRole('button')).toContainText('API tokens');
});
