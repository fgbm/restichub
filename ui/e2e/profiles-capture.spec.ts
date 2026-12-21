import { expect, test, type Page } from '@playwright/test';
import { mkdirSync } from 'node:fs';

// Captures the Profiles list and the profile editor page for a review. It runs only with CAPTURE and CAPTURE_DIR set, so CI
// skips it (FR-PF-01, FR-PF-04).
const dir = process.env.CAPTURE_DIR;
test.skip(!process.env.CAPTURE || !dir, 'set CAPTURE and CAPTURE_DIR to write the screenshots');
test.describe.configure({ mode: 'serial' });

const out = dir as string;

type Labels = {
	nav: string;
	repositories: string;
	profiles: string;
	addProfile: string;
	moreActions: (name: string) => string;
};

const EN: Labels = {
	nav: 'Primary navigation',
	repositories: 'Repositories',
	profiles: 'Profiles',
	addProfile: 'Add profile',
	moreActions: (name) => `More actions for ${name}`
};
const RU: Labels = {
	nav: 'Основная навигация',
	repositories: 'Репозитории',
	profiles: 'Профили',
	addProfile: 'Добавить профиль',
	moreActions: (name) => `Другие действия: ${name}`
};

async function signIn(page: Page, labels: Labels): Promise<void> {
	await page.goto('/sign-in');
	await page.locator('#signin-username').fill('admin');
	await page.locator('#signin-password').fill('secret');
	await page.locator('form button[type="submit"]').click();
	await expect(page.getByRole('navigation', { name: labels.nav })).toBeVisible();
}

async function open(page: Page, labels: Labels, name: string): Promise<void> {
	await page
		.getByRole('navigation', { name: labels.nav })
		.getByRole('link', { name, exact: true })
		.click();
	await page.getByRole('heading', { level: 1 }).waitFor();
}

// A profile needs a repository, and the sample profile points at the first one. The form fields
// use fixed ids, so the helper works in both languages.
async function createRepository(page: Page, labels: Labels): Promise<void> {
	await open(page, labels, labels.repositories);
	await page
		.getByRole('button')
		.filter({ hasText: /(Add (the first )?repository|Добавить (первый )?репозиторий)/ })
		.first()
		.click();
	await page.locator('#repo-name').fill('s3-prod');
	await page.locator('#repo-endpoint').fill('https://s3.example.net');
	await page.locator('#repo-bucket').fill('backups-prod');
	await page.locator('#repo-password').fill('repo-password');
	await page.locator('#repo-s3-access-key').fill('access-key');
	await page.locator('#repo-s3-secret-key').fill('secret-key');
	await page.locator('form button[type="submit"]').click();
	await expect(page.locator('#repo-name')).toHaveCount(0);
}

async function shot(page: Page, name: string, scheme: string): Promise<void> {
	await page.evaluate(() =>
		document
			.querySelectorAll<HTMLButtonElement>('.toast button')
			.forEach((button) => button.click())
	);
	await page.waitForTimeout(250);
	await page.screenshot({ path: `${out}/${name}-${scheme}-app.png` });
}

async function capture(page: Page, scheme: string, labels: Labels, suffix: string): Promise<void> {
	mkdirSync(out, { recursive: true });
	await page.setViewportSize({ width: 1440, height: 900 });
	await page.emulateMedia({ colorScheme: scheme });
	await page.addInitScript(() => {
		localStorage.setItem('restichub.mock.agents', 'sample');
		localStorage.setItem('restichub.mock.profiles', 'sample');
	});
	if (labels === RU) {
		await page.addInitScript(() => localStorage.setItem('restichub.locale', 'ru'));
	}
	await signIn(page, labels);
	await createRepository(page, labels);

	await open(page, labels, labels.profiles);
	await page.getByText('web-daily').first().waitFor();
	await shot(page, `list${suffix}`, scheme);

	// A new profile with every section collapsed except the first two.
	await page.getByRole('button', { name: labels.addProfile, exact: true }).click();
	await page.locator('#profile-name').fill('mac-files');
	await page.locator('#profile-system').selectOption('macos');
	await page.locator('#profile-paths-macos').fill('/Users');
	await page.waitForTimeout(150);
	await shot(page, `new-collapsed${suffix}`, scheme);

	// The sample profile with the retention section open.
	await open(page, labels, labels.profiles);
	await page.getByRole('link', { name: 'web-daily', exact: true }).click();
	await page.locator('#profile-name').waitFor();
	await page.locator('[data-section="retention"] .section__toggle').click();
	await page.locator('[data-section="retention"]').scrollIntoViewIfNeeded();
	await page.waitForTimeout(150);
	await shot(page, `edit-retention${suffix}`, scheme);
	await page.locator('[data-section="retention"]').screenshot({
		path: `${out}/edit-retention-section-${scheme}${suffix}-app.png`
	});

	// The page scrolled to the limits: the side panel and the save bar stay in view.
	await page.locator('[data-section="limits"] .section__toggle').click();
	await page.locator('[data-section="limits"]').scrollIntoViewIfNeeded();
	await page.mouse.wheel(0, 2000);
	await page.waitForTimeout(250);
	await shot(page, `edit-limits${suffix}`, scheme);
}

test('capture the profile editor in Russian, light', async ({ page }) => {
	await capture(page, 'light', RU, '-ru');
});

test('capture the profile editor in Russian, dark', async ({ page }) => {
	await capture(page, 'dark', RU, '-ru');
});

test('capture the profile editor in English, light', async ({ page }) => {
	await capture(page, 'light', EN, '');
});
