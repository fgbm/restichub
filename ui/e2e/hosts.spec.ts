import { expect, test, type Page } from '@playwright/test';

// The Hosts screen lists the agents and creates an enrollment token (FR-ID-01, ADR-0026).
async function signIn(page: Page): Promise<void> {
	await page.goto('/sign-in');
	await page.locator('#signin-username').fill('admin');
	await page.locator('#signin-password').fill('secret');
	await page.getByRole('button', { name: 'Sign in', exact: true }).click();
	await expect(page.getByRole('navigation', { name: 'Primary navigation' })).toBeVisible();
}

test('ac_in_04 the hosts screen shows the install commands one time', async ({ page }) => {
	await signIn(page);
	await page.getByRole('link', { name: 'Hosts' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Hosts' })).toBeVisible();
	// The mock holds no agent, so the empty state shows.
	await expect(page.getByText('No hosts')).toBeVisible();

	await page.getByRole('button', { name: 'Add host' }).click();
	await page.locator('#host-labels').fill('web');
	await page.getByRole('button', { name: 'Show the command' }).click();

	const origin = await page.evaluate(() => window.location.origin);
	const value = 're_EXAMPLEONLYVALUE00000000000000000000000000';
	const dialog = page.getByRole('dialog', { name: 'Install the agent on the host' });
	const command = dialog.locator('.command__text:visible');
	// The command carries this installation URL, not a placeholder (ADR-0032).
	const options = `--url ${origin} --token ${value} --restic-source github`;
	await expect(command).toHaveText(
		`curl -fsSL ${origin}/download/agent-install.sh | sudo sh -s -- ${options}`
	);
	await dialog.getByRole('tab', { name: 'Windows' }).click();
	await expect(command).toContainText(
		`(iwr -UseBasicParsing ${origin}/download/agent-install.ps1).Content)) ${options}`
	);
	await expect(dialog.getByText('This command appears one time only')).toBeVisible();

	await dialog.getByRole('button', { name: 'Done' }).click();
	await expect(page.getByText('Pending registrations')).toBeVisible();
	await expect(page.getByText(value)).toHaveCount(0);
});

test('a created registration appears pending and a cancel removes it', async ({ page }) => {
	await signIn(page);
	await page.getByRole('link', { name: 'Hosts' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Hosts' })).toBeVisible();

	await page.getByRole('button', { name: 'Add host' }).click();
	await page.locator('#host-labels').fill('web');
	await page.getByRole('button', { name: 'Show the command' }).click();
	await page.locator('.command:visible').waitFor();
	await page.getByRole('button', { name: 'Done' }).click();

	await expect(page.getByText('Pending registrations')).toBeVisible();
	const pending = page.getByRole('list', { name: 'Pending registrations' });
	await expect(pending.getByText('labels: web')).toBeVisible();

	// The closed add dialog stays mounted for a frame and shows a Cancel button too.
	await pending.getByRole('button', { name: /^Cancel the token/ }).click();
	const dialog = page.getByRole('dialog', { name: 'Cancel the registration?' });
	await dialog.getByRole('button', { name: 'Cancel' }).click();

	await expect(page.getByText('Pending registrations')).toBeHidden();
});

test('ac_id_12 an Admin edits the name and the labels of a host', async ({ page }) => {
	await page.addInitScript(() => localStorage.setItem('restichub.mock.agents', 'sample'));
	await signIn(page);
	await page
		.getByRole('navigation', { name: 'Primary navigation' })
		.getByRole('link', { name: 'Hosts', exact: true })
		.click();
	await page.getByText('win-fs01', { exact: true }).waitFor();

	await page.getByRole('button', { name: 'More actions for win-fs01', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Edit' }).click();

	const dialog = page.getByRole('dialog', { name: 'Edit the host' });
	await dialog.locator('#host-name').fill('win-fs01-renamed');
	await dialog.getByRole('button', { name: 'Remove prod' }).click();
	await dialog.getByRole('button', { name: 'Remove files' }).click();
	await dialog.locator('#host-edit-labels').fill('backup-test ');
	await dialog.getByRole('button', { name: 'Save' }).click();

	await expect(page.getByText('win-fs01-renamed', { exact: true })).toBeVisible();
	await expect(page.getByText('backup-test', { exact: true })).toBeVisible();
});

test('the hosts list fits 1440 px without a horizontal scroll (FR-ID-11)', async ({ page }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await page.addInitScript(() => localStorage.setItem('restichub.mock.agents', 'sample'));
	await signIn(page);
	await page
		.getByRole('navigation', { name: 'Primary navigation' })
		.getByRole('link', { name: 'Hosts', exact: true })
		.click();
	await page.getByText('win-fs01', { exact: true }).waitFor();

	const overflow = await page.evaluate(
		() => document.documentElement.scrollWidth - document.documentElement.clientWidth
	);
	expect(overflow).toBeLessThanOrEqual(0);
	await expect(page.getByText('Possible duplicate').first()).toBeVisible();
});

test('a host page shows the host and its dangerous actions open small dialogs', async ({
	page
}) => {
	await page.addInitScript(() => localStorage.setItem('restichub.mock.agents', 'sample'));
	await signIn(page);
	await page
		.getByRole('navigation', { name: 'Primary navigation' })
		.getByRole('link', { name: 'Hosts', exact: true })
		.click();
	await page.getByRole('link', { name: 'srv-db-01', exact: true }).click();

	await expect(page.getByRole('heading', { level: 1, name: 'srv-db-01' })).toBeVisible();
	await expect(page.locator('[data-section="restore"] input[readonly]')).toHaveValue(
		'/var/lib/restichub-restore'
	);
	await expect(page.getByRole('link', { name: 'Restore to this host' })).toBeVisible();

	await page.getByRole('button', { name: 'Revoke agent' }).click();
	const dialog = page.getByRole('dialog', { name: 'Revoke the host?' });
	await expect(dialog).toBeVisible();
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	await expect(dialog).toBeHidden();

	await page.getByRole('button', { name: 'Edit' }).click();
	const edit = page.getByRole('dialog', { name: 'Edit the host' });
	await edit.locator('#host-name').fill('srv-db-02');
	await edit.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'srv-db-02' })).toBeVisible();
});

test('the hosts list keeps the row menu inside a 390 px screen', async ({ page }) => {
	await page.setViewportSize({ width: 390, height: 844 });
	await page.addInitScript(() => localStorage.setItem('restichub.mock.agents', 'sample'));
	await signIn(page);
	await page
		.getByRole('navigation', { name: 'Primary navigation' })
		.getByRole('link', { name: 'Hosts', exact: true })
		.click();
	await page.getByText('win-fs01', { exact: true }).waitFor();

	const button = page.getByRole('button', { name: 'More actions for win-fs01', exact: true });
	await expect(button).toBeVisible();
	const box = await button.boundingBox();
	expect(box).not.toBeNull();
	expect((box?.x ?? 0) + (box?.width ?? 0)).toBeLessThanOrEqual(390);
	const overflow = await page.evaluate(
		() => document.documentElement.scrollWidth - document.documentElement.clientWidth
	);
	expect(overflow).toBeLessThanOrEqual(0);
	// A narrow list keeps the first two fields of line 2.
	const item = page.locator('li.item').filter({ hasText: 'win-fs01' }).first();
	await expect(item.locator('.item__field--extra').first()).toBeHidden();
	await expect(item.locator('.item__field').first()).toBeVisible();
});
