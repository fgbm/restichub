/*
 * The profile editor with an imported document: an unsaved new profile (AC-PF-11) and the review
 * of the imported scripts before the save (AC-PF-13).
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '#lib/api/index.ts';
import ProfileEditor from './ProfileEditor.svelte';

const mocks = vi.hoisted(() => ({
	listProfiles: vi.fn(),
	listRepositories: vi.fn(),
	listAgents: vi.fn(),
	listPlans: vi.fn(),
	getJobLimitDefaults: vi.fn(),
	listScriptTemplates: vi.fn(),
	listJobTemplates: vi.fn(),
	listSecrets: vi.fn(),
	createProfile: vi.fn(),
	previewProfile: vi.fn(),
	pushToast: vi.fn(),
	goto: vi.fn()
}));
const navigation = vi.hoisted(() => ({
	guards: [] as ((navigation: { type: string; cancel: () => void }) => void)[]
}));

vi.mock('$app/paths', () => ({
	resolve: (path: string, params?: Record<string, string>) =>
		params ? path.replace('[id]', params.id) : path
}));
vi.mock('$app/navigation', () => ({
	goto: mocks.goto,
	beforeNavigate: (guard: (navigation: { type: string; cancel: () => void }) => void) => {
		navigation.guards.push(guard);
	}
}));
vi.mock('#lib/stores/session.svelte.ts', () => ({
	getSession: () => ({
		user: { id: 'u_01', username: 'admin', display_name: 'Anna', role: 'admin' },
		tenant: { id: 't_01', name: 'acme' },
		role: 'admin'
	})
}));
vi.mock('#lib/stores/toasts.svelte.ts', () => ({ pushToast: mocks.pushToast }));
vi.mock('#lib/api/index.ts', async (importOriginal) => {
	const actual = await importOriginal<typeof import('#lib/api/index.ts')>();
	const { pushToast, goto, ...service } = mocks;
	void pushToast;
	void goto;
	return { ...actual, service: { ...actual.service, ...service } };
});

const BODY = 'set -euo pipefail\npg_dump --no-password --file=/var/backups/app.dump\n';

function imported(overrides: Record<string, unknown> = {}) {
	return {
		name: 'PostgreSQL app dump',
		paths: { all: [], windows: [], linux: ['/var/backups/app.dump'], macos: [] },
		excludes: [],
		exclude_files: [],
		tags: [],
		options: {
			use_fs_snapshot: false,
			one_file_system: false,
			exclude_caches: false,
			limit_upload_kib: 0,
			limit_download_kib: 0,
			priority: 'normal' as const,
			stall_timeout_minutes: 60,
			max_duration_minutes: 2880
		},
		parameters: [
			{
				name: 'app_pg_password',
				kind: 'secret' as const,
				required: true,
				description: 'Password',
				hidden: false
			}
		],
		scripts: [
			{
				name: 'Clean up',
				interpreter: 'sh' as const,
				phase: 'finally' as const,
				timeout_seconds: 0,
				failure_policy: 'continue' as const,
				env: [],
				body: 'rm -f /var/backups/app.dump\n'
			},
			{
				name: 'Dump the app database',
				interpreter: 'bash' as const,
				phase: 'before' as const,
				timeout_seconds: 3600,
				failure_policy: 'abort_backup' as const,
				env: [{ name: 'PGPASSWORD', kind: 'parameter' as const, value: 'app_pg_password' }],
				body: BODY
			}
		],
		retention: null,
		check: null,
		...overrides
	};
}

beforeEach(() => {
	for (const mock of Object.values(mocks)) mock.mockReset();
	navigation.guards = [];
	mocks.listProfiles.mockResolvedValue([]);
	mocks.listRepositories.mockResolvedValue([]);
	mocks.listAgents.mockResolvedValue([]);
	mocks.listPlans.mockResolvedValue([]);
	mocks.getJobLimitDefaults.mockResolvedValue({
		stall_timeout_minutes: 60,
		max_duration_minutes: 2880
	});
	mocks.listScriptTemplates.mockResolvedValue([]);
	mocks.listJobTemplates.mockResolvedValue([]);
	mocks.listSecrets.mockResolvedValue([]);
	mocks.createProfile.mockResolvedValue({
		profile: { ...imported(), id: 'p_9' },
		warnings: [],
		plan_warnings: []
	});
});

async function openEditor(draft = imported()) {
	render(ProfileEditor, { imported: draft });
	await screen.findByRole('heading', { level: 1, name: 'New profile' });
	await waitFor(() =>
		expect(document.querySelector<HTMLInputElement>('#profile-name')?.value).toBe(draft.name)
	);
}

describe('AC-PF-11 the imported profile in the editor', () => {
	it('ac_pf_11_the_import_is_an_unsaved_new_profile_and_keeps_no_retention', async () => {
		await openEditor(imported({ scripts: [] }));
		expect(screen.getByText('The changes are not saved')).toBeInTheDocument();
		const cancel = vi.fn();
		for (const guard of navigation.guards) guard({ type: 'leave', cancel });
		expect(cancel).toHaveBeenCalled();
		await userEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => expect(mocks.createProfile).toHaveBeenCalledTimes(1));
		const request = mocks.createProfile.mock.calls[0][0];
		expect(request.name).toBe('PostgreSQL app dump');
		expect(request.retention).toBeNull();
		expect(request.paths.linux).toEqual(['/var/backups/app.dump']);
	});

	it('ac_pf_11_a_taken_name_keeps_the_form_open', async () => {
		mocks.createProfile.mockRejectedValue(
			new ApiError({ status: 409, code: 'conflict', title: 'Conflict' })
		);
		await openEditor(imported({ scripts: [] }));
		await userEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(await screen.findByText(/^The record already exists/)).toBeInTheDocument();
		expect(mocks.goto).not.toHaveBeenCalled();
		expect(document.querySelector<HTMLInputElement>('#profile-name')?.value).toBe(
			'PostgreSQL app dump'
		);
	});
});

describe('AC-PF-13 the review of the imported scripts', () => {
	it('ac_pf_13_the_save_waits_for_an_explicit_review_of_all_scripts', async () => {
		await openEditor();
		expect(
			screen.getByText('Read the code of the imported scripts before you save the profile.')
		).toBeInTheDocument();
		await userEvent.click(screen.getByRole('button', { name: 'Save' }));
		const panel = await screen.findByRole('dialog', { name: 'Imported scripts' });
		expect(mocks.createProfile).not.toHaveBeenCalled();
		const names = within(panel)
			.getAllByText(/^\d\. /)
			.map((node) => node.textContent);
		expect(names).toEqual(['1. Dump the app database', '2. Clean up']);
		expect(within(panel).getByText('Gets a secret')).toBeInTheDocument();
		expect(within(panel).getByText(/parameter app_pg_password/)).toBeInTheDocument();
		expect(within(panel).getByText(/pg_dump --no-password/)).toBeInTheDocument();
		expect(within(panel).getByText('Bash · 3600 s · Stop the backup')).toBeInTheDocument();

		await userEvent.click(within(panel).getByRole('button', { name: 'Confirm and save' }));
		expect(await within(panel).findByRole('alert')).toHaveTextContent(
			'Select the confirmation first.'
		);
		expect(mocks.createProfile).not.toHaveBeenCalled();

		await userEvent.click(within(panel).getByRole('checkbox'));
		await userEvent.click(within(panel).getByRole('button', { name: 'Confirm and save' }));
		await waitFor(() => expect(mocks.createProfile).toHaveBeenCalledTimes(1));
		const scripts = mocks.createProfile.mock.calls[0][0].scripts;
		expect(scripts.map((script: { body: string }) => script.body)).toContain(BODY);
		expect(scripts[1].env).toEqual([
			{ name: 'PGPASSWORD', kind: 'parameter', value: 'app_pg_password' }
		]);
	});

	it('ac_pf_13_a_change_of_a_parameter_after_the_review_asks_again', async () => {
		mocks.createProfile.mockRejectedValue(
			new ApiError({ status: 409, code: 'conflict', title: 'Conflict' })
		);
		await openEditor();
		await userEvent.click(screen.getByRole('button', { name: 'Save' }));
		const panel = await screen.findByRole('dialog', { name: 'Imported scripts' });
		await userEvent.click(within(panel).getByRole('checkbox'));
		await userEvent.click(within(panel).getByRole('button', { name: 'Confirm and save' }));
		await waitFor(() => expect(mocks.createProfile).toHaveBeenCalledTimes(1));
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Imported scripts' })).toBeNull()
		);
		expect(
			screen.queryByText('Read the code of the imported scripts before you save the profile.')
		).toBeNull();

		await userEvent.click(screen.getByRole('button', { name: /^Parameters/ }));
		const description = await screen.findByDisplayValue('Password');
		fireEvent.input(description, { target: { value: 'Password of the backup role' } });
		expect(
			await screen.findByText('Read the code of the imported scripts before you save the profile.')
		).toBeInTheDocument();
		await userEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(await screen.findByRole('dialog', { name: 'Imported scripts' })).toBeInTheDocument();
		expect(mocks.createProfile).toHaveBeenCalledTimes(1);
	});
});
