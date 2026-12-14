/*
 * The system of a profile in the editor: one list of paths for one system, VSS only for Windows
 * and a host of the system in the commands panel (FR-PF-14, AC-PF-15).
 */
import { render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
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

vi.mock('$app/paths', () => ({
	resolve: (path: string, params?: Record<string, string>) =>
		params ? path.replace('[id]', params.id) : path
}));
vi.mock('$app/navigation', () => ({ goto: mocks.goto, beforeNavigate: () => {} }));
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

const NO_PATHS = { all: [], windows: [], linux: [], macos: [] };

function imported(paths: Record<string, string[]>, vss = false) {
	return {
		name: 'files',
		paths: { ...NO_PATHS, ...paths },
		excludes: [],
		exclude_files: [],
		tags: [],
		options: {
			use_fs_snapshot: vss,
			one_file_system: false,
			exclude_caches: false,
			limit_upload_kib: 0,
			limit_download_kib: 0,
			priority: 'normal' as const,
			stall_timeout_minutes: 60,
			max_duration_minutes: 2880
		},
		parameters: [],
		scripts: [],
		retention: null,
		check: null
	};
}

function host(id: string, hostname: string, os: string) {
	return {
		id,
		hostname,
		os,
		arch: 'amd64',
		labels: [],
		status: 'active',
		online: true,
		first_connected_at: '2026-01-01T00:00:00Z',
		last_seen_at: '2026-01-01T00:00:00Z'
	};
}

beforeEach(() => {
	for (const mock of Object.values(mocks)) mock.mockReset();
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
		profile: { ...imported({}), id: 'p_9' },
		warnings: [],
		plan_warnings: []
	});
	mocks.previewProfile.mockResolvedValue({ repository_id: 'r_1', steps: [] });
});

function select(): HTMLSelectElement {
	return screen.getByLabelText('System');
}

async function openImported(draft: ReturnType<typeof imported>) {
	render(ProfileEditor, { imported: draft });
	await screen.findByRole('heading', { level: 1, name: 'New profile' });
	await waitFor(() => expect(select().value).not.toBe(''));
}

describe('AC-PF-15 the system of a profile', () => {
	it('ac_pf_15_a_new_profile_shows_the_paths_after_the_system_choice', async () => {
		const u = userEvent.setup();
		render(ProfileEditor);
		await screen.findByRole('heading', { level: 1, name: 'New profile' });
		expect(select().value).toBe('');
		expect(screen.queryByLabelText(/^Paths/)).toBeNull();
		expect(screen.queryByLabelText(/^All systems/)).toBeNull();

		await u.selectOptions(select(), 'windows');
		expect(screen.getByText('The profile runs only on Windows hosts.')).toBeInTheDocument();
		await u.type(screen.getByLabelText(/^Paths/), 'C:\\Data');
		await u.selectOptions(select(), 'linux');
		await u.type(screen.getByLabelText(/^Profile/), 'files');
		await u.click(screen.getByRole('button', { name: 'Save' }));

		await waitFor(() => expect(mocks.createProfile).toHaveBeenCalledTimes(1));
		expect(mocks.createProfile.mock.calls[0][0].paths).toEqual({
			...NO_PATHS,
			linux: ['C:\\Data']
		});
	});

	it('ac_pf_15_vss_shows_only_for_a_windows_profile', async () => {
		const u = userEvent.setup();
		render(ProfileEditor);
		await screen.findByRole('heading', { level: 1, name: 'New profile' });
		await u.selectOptions(select(), 'windows');
		await u.click(screen.getByRole('switch', { name: 'Turn on the section "Backup options"' }));
		expect(screen.getByLabelText(/^Use a file system snapshot/)).toBeInTheDocument();

		await u.selectOptions(select(), 'linux');
		expect(screen.queryByLabelText(/^Use a file system snapshot/)).toBeNull();
	});

	it('ac_pf_15_vss_of_another_system_stays_until_the_person_clears_it', async () => {
		const u = userEvent.setup();
		await openImported(imported({ all: ['/srv'] }, true));
		expect(select().value).toBe('several');
		await u.click(screen.getByRole('button', { name: /^Backup options/ }));
		const vss = screen.getByLabelText(/^Use a file system snapshot/);
		expect(vss).toBeChecked();
		expect(vss).toHaveAccessibleDescription(/VSS works only in a Windows profile/);
	});

	it('ac_pf_15_one_system_needs_the_paths_of_the_others_empty', async () => {
		const u = userEvent.setup();
		await openImported(imported({ all: ['/data'], windows: ['C:\\Data'] }));
		const option = (value: string) =>
			select().querySelector<HTMLOptionElement>(`option[value="${value}"]`);
		expect(option('windows')?.disabled).toBe(false);
		expect(option('linux')?.disabled).toBe(true);
		expect(option('macos')?.disabled).toBe(true);

		await u.selectOptions(select(), 'windows');
		expect(screen.getByLabelText(/^Paths/)).toHaveValue('/data\nC:\\Data');
	});

	it('ac_pf_15_the_commands_panel_takes_a_host_of_the_system', async () => {
		const u = userEvent.setup();
		mocks.listAgents.mockResolvedValue([
			host('a_1', 'db-01', 'linux'),
			host('a_2', 'win-fs01', 'windows')
		]);
		await openImported(imported({ windows: ['C:\\Data'] }));
		await u.click(screen.getByRole('button', { name: 'Restic commands' }));
		await waitFor(() => expect(mocks.previewProfile).toHaveBeenCalled());
		expect(mocks.previewProfile.mock.calls[0][0].agent_id).toBe('a_2');
	});
});
