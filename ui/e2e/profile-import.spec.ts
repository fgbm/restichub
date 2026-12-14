import { readFileSync } from 'node:fs';
import { expect, test, type Page } from '@playwright/test';

// The import of a profile document: the check on the server, the result, the editor, the review of
// the scripts and the save (AC-PF-11, AC-PF-12, AC-PF-13). The mock knows the examples of the
// prompt by their exact text.
const example = (name: string) =>
	readFileSync(new URL(`../src/lib/examples/${name}`, import.meta.url), 'utf8');

async function signIn(page: Page): Promise<void> {
	await page.goto('/sign-in');
	await page.locator('#signin-username').fill('admin');
	await page.locator('#signin-password').fill('secret');
	await page.getByRole('button', { name: 'Sign in', exact: true }).click();
	await expect(page.getByRole('navigation', { name: 'Primary navigation' })).toBeVisible();
}

test('ac_pf_13 an imported profile with a script is saved after the review', async ({ page }) => {
	await signIn(page);
	await page
		.getByRole('navigation', { name: 'Primary navigation' })
		.getByRole('link', { name: 'Profiles', exact: true })
		.click();
	await page.getByRole('button', { name: 'Import' }).click();
	await expect(page).toHaveURL(/\/profiles\/new\?import=1$/);
	await expect(page.getByRole('heading', { level: 1, name: 'Import profile' })).toBeVisible();

	await page.locator('#import-yaml').fill('format: restichub/profile/v1\nprofile: [\n');
	await page.getByRole('button', { name: 'Check' }).click();
	await expect(page.getByText('Line 1, column 1 · yaml')).toBeVisible();

	await page.locator('#import-yaml').fill(example('profile-script.yaml'));
	await expect(page.getByText('The text changed after the check. Check it again.')).toBeVisible();
	await page.getByRole('button', { name: 'Check' }).click();
	await expect(page.getByText('The document is correct. ResticHub saved nothing.')).toBeVisible();
	await expect(page.getByText('Linux only')).toBeVisible();
	await page.getByRole('button', { name: 'Open in editor' }).click();

	await expect(page.getByRole('heading', { level: 1, name: 'New profile' })).toBeVisible();
	await expect(page.locator('#profile-name')).toHaveValue('PostgreSQL app dump');
	await page.getByRole('button', { name: 'Save' }).click();
	const review = page.getByRole('dialog', { name: 'Imported scripts' });
	await expect(review.getByText('Gets a secret')).toBeVisible();
	await expect(review.getByText(/pg_dump --no-password/)).toBeVisible();
	await review.getByRole('checkbox').check();
	await review.getByRole('button', { name: 'Confirm and save' }).click();
	await expect(page.getByText('The profile is created.')).toBeVisible();
	await expect(page.getByRole('link', { name: 'PostgreSQL app dump' })).toBeVisible();
});
