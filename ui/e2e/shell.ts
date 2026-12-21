import type { Page } from '@playwright/test';

// The shell hides the tabs that do not fit after its first layout, so wait for that frame.
async function settled(page: Page): Promise<void> {
	await page.evaluate(
		() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))
	);
}

// A narrow window keeps some tabs in the "More" menu.
export async function openTab(page: Page, name: string): Promise<void> {
	const nav = page.locator('nav.tabs');
	await nav.waitFor();
	await settled(page);
	const tab = nav.getByRole('link', { name, exact: true });
	if (await tab.isVisible()) {
		await tab.click();
		return;
	}
	await nav.getByRole('button').click();
	await page.getByRole('menuitem', { name, exact: true }).click();
}

// A tab in the "More" menu is not a link, so the menu item is found by the label of the tab.
export async function openTabAt(page: Page, href: string): Promise<void> {
	const nav = page.locator('nav.tabs');
	await nav.waitFor();
	await settled(page);
	const tab = nav.locator(`:scope > a[href="${href}"]`);
	if (await tab.isVisible()) {
		await tab.click();
		return;
	}
	const name = (await tab.textContent())?.trim() ?? href;
	await nav.getByRole('button').click();
	await page.getByRole('menuitem', { name, exact: true }).click();
}

// A narrow window shows the settings sections in one menu.
export async function openSettingsSection(page: Page, name: string): Promise<void> {
	const subnav = page.locator('nav.subnav');
	await subnav.waitFor();
	await settled(page);
	const link = subnav.getByRole('link', { name, exact: true });
	if (await link.isVisible()) {
		await link.click();
		return;
	}
	await subnav.getByRole('button').click();
	await page.getByRole('menuitemradio', { name, exact: true }).click();
}
