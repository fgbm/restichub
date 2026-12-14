/*
 * The profile import page: the paste and the file (AC-PF-11), the check on the server and the stale
 * result (AC-PF-12), the script right (AC-PF-13), the prompt and the error report (AC-PF-14).
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError, ForbiddenError, type ApiProblem } from '#lib/api/index.ts';
import ProfileImport from './ProfileImport.svelte';

const mocks = vi.hoisted(() => ({
	validateProfileImport: vi.fn(),
	pushToast: vi.fn(),
	writeText: vi.fn()
}));
const navigation = vi.hoisted(() => ({
	guards: [] as ((navigation: { type: string; cancel: () => void }) => void)[]
}));
const session = vi.hoisted(() => ({ role: 'admin' as string }));

vi.mock('$app/navigation', () => ({
	goto: vi.fn(),
	beforeNavigate: (guard: (navigation: { type: string; cancel: () => void }) => void) => {
		navigation.guards.push(guard);
	}
}));
vi.mock('#lib/stores/session.svelte.ts', () => ({
	hasRole: (...roles: string[]) => roles.includes(session.role)
}));
vi.mock('#lib/stores/toasts.svelte.ts', () => ({ pushToast: mocks.pushToast }));
vi.mock('#lib/api/index.ts', async (importOriginal) => {
	const actual = await importOriginal<typeof import('#lib/api/index.ts')>();
	return {
		...actual,
		service: { ...actual.service, validateProfileImport: mocks.validateProfileImport }
	};
});

const DOCUMENT = "format: restichub/profile/v1\nprofile:\n  name: 'Site'\n";

function draft(overrides: Record<string, unknown> = {}) {
	return {
		name: 'Site',
		paths: { all: [], windows: [], linux: ['/'], macos: [] },
		excludes: [],
		exclude_files: [],
		tags: [],
		options: {
			use_fs_snapshot: false,
			one_file_system: false,
			exclude_caches: false,
			limit_upload_kib: 0,
			limit_download_kib: 0,
			priority: 'normal',
			stall_timeout_minutes: 60,
			max_duration_minutes: 2880
		},
		parameters: [{ name: 'site', kind: 'text', required: true, description: null, hidden: false }],
		scripts: [],
		retention: { keep_daily: 7 },
		check: null,
		...overrides
	};
}

function problem(overrides: Partial<ApiProblem> = {}): ApiError {
	return new ApiError({
		status: 400,
		code: 'invalid_argument',
		title: 'Bad Request',
		...overrides
	});
}

function yamlField(): HTMLTextAreaElement {
	return document.getElementById('import-yaml') as HTMLTextAreaElement;
}

function setYaml(text: string): void {
	// A paste of a large document: one input event, not a key per character.
	fireEvent.input(yamlField(), { target: { value: text } });
}

beforeEach(() => {
	for (const mock of Object.values(mocks)) mock.mockReset();
	navigation.guards = [];
	session.role = 'admin';
	Object.defineProperty(navigator, 'clipboard', {
		configurable: true,
		value: { writeText: mocks.writeText }
	});
	mocks.writeText.mockResolvedValue(undefined);
	mocks.validateProfileImport.mockResolvedValue({ profile: draft(), warnings: [] });
});

describe('AC-PF-11 the paste and the file', () => {
	it('ac_pf_11_a_pasted_document_opens_in_the_editor_after_the_check', async () => {
		const onopen = vi.fn();
		render(ProfileImport, { onopen });
		setYaml(DOCUMENT);
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		expect(mocks.validateProfileImport).toHaveBeenCalledWith(DOCUMENT);
		await screen.findByText('The document is correct. ResticHub saved nothing.');
		expect(screen.getByText('Linux only')).toBeInTheDocument();
		expect(screen.getByText('The path / holds a whole disk.')).toBeInTheDocument();
		expect(screen.getByText(/Retention removes old snapshots/)).toBeInTheDocument();
		expect(screen.getByText('Values that a host or a plan must supply: site.')).toBeInTheDocument();
		await userEvent.click(screen.getByRole('button', { name: 'Open in editor' }));
		expect(onopen).toHaveBeenCalledWith(draft());
	});

	it('ac_pf_11_the_scope_replaces_the_warnings_of_the_systems_without_paths', async () => {
		mocks.validateProfileImport.mockResolvedValue({
			profile: draft({ paths: { all: [], windows: [], linux: ['/'], macos: ['/'] } }),
			warnings: [
				{ field: 'paths', reason: 'empty', os: 'windows' },
				{ field: 'options.use_fs_snapshot', reason: 'unsupported', os: 'linux' }
			]
		});
		render(ProfileImport, { onopen: vi.fn() });
		setYaml(DOCUMENT);
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		await screen.findByText('Linux · macOS');
		expect(screen.getAllByText('The path / holds a whole disk.')).toHaveLength(1);
		expect(screen.getByText('The profile will have warnings.')).toBeInTheDocument();
		expect(screen.queryByText(/has no paths/)).toBeNull();
	});

	it('ac_pf_11_a_file_fills_the_same_field_and_sends_the_same_text', async () => {
		render(ProfileImport, { onopen: vi.fn() });
		const input = screen.getByTestId('import-file') as HTMLInputElement;
		await userEvent.upload(input, new File([DOCUMENT], 'site.yaml'));
		await waitFor(() => expect(yamlField().value).toBe(DOCUMENT));
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		expect(mocks.validateProfileImport).toHaveBeenCalledWith(DOCUMENT);
	});

	it('ac_pf_11_a_file_asks_before_it_replaces_a_text', async () => {
		render(ProfileImport, { onopen: vi.fn() });
		setYaml('profile: {}\n');
		const input = screen.getByTestId('import-file') as HTMLInputElement;
		await userEvent.upload(input, new File([DOCUMENT], 'site.yml'));
		await screen.findByText('The file site.yml replaces the text in the field.');
		expect(yamlField().value).toBe('profile: {}\n');
		await userEvent.click(screen.getByRole('button', { name: 'Replace' }));
		expect(yamlField().value).toBe(DOCUMENT);
	});

	it('ac_pf_11_a_text_in_the_field_keeps_the_page_from_a_silent_leave', () => {
		render(ProfileImport, { onopen: vi.fn() });
		setYaml(DOCUMENT);
		const cancel = vi.fn();
		for (const guard of navigation.guards) guard({ type: 'leave', cancel });
		expect(cancel).toHaveBeenCalled();
	});
});

describe('AC-PF-12 the check', () => {
	it('ac_pf_12_an_edit_voids_the_result_and_a_late_answer_does_not_return_it', async () => {
		let answer: (value: unknown) => void = () => {};
		mocks.validateProfileImport.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
		render(ProfileImport, { onopen: vi.fn() });
		setYaml(DOCUMENT);
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		setYaml(`${DOCUMENT}#`);
		answer({ profile: draft(), warnings: [] });
		await screen.findByText('The text changed after the check. Check it again.');
		expect(screen.queryByRole('button', { name: 'Open in editor' })).not.toBeInTheDocument();
	});

	it('ac_pf_12_an_error_shows_the_position_and_puts_the_cursor_there', async () => {
		mocks.validateProfileImport.mockRejectedValue(
			problem({ field: 'yaml', reason: 'yaml_duplicate_key', line: 3, column: 3 })
		);
		render(ProfileImport, { onopen: vi.fn() });
		setYaml(DOCUMENT);
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		await screen.findByText('The key occurs two times.');
		expect(screen.getByText('Line 3, column 3 · yaml')).toBeInTheDocument();
		await waitFor(() => expect(document.activeElement).toBe(yamlField()));
		expect(yamlField().selectionStart).toBe(DOCUMENT.indexOf('name'));
		expect(yamlField().value).toBe(DOCUMENT);
	});

	it('ac_pf_12_an_empty_field_is_not_sent', async () => {
		render(ProfileImport, { onopen: vi.fn() });
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		expect(await screen.findByText('Paste a document or select a file.')).toBeInTheDocument();
		expect(mocks.validateProfileImport).not.toHaveBeenCalled();
	});
});

describe('AC-PF-13 the script right', () => {
	it('ac_pf_13_a_refusal_for_scripts_says_why', async () => {
		mocks.validateProfileImport.mockRejectedValue(
			new ForbiddenError({ status: 403, code: 'forbidden', title: 'Forbidden' })
		);
		session.role = 'operator';
		render(ProfileImport, { onopen: vi.fn() });
		setYaml(DOCUMENT);
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		expect(await screen.findByText(/The document has scripts/)).toBeInTheDocument();
	});

	it('ac_pf_13_the_prompt_of_an_operator_has_no_script_fields', async () => {
		session.role = 'operator';
		render(ProfileImport, { onopen: vi.fn() });
		expect(screen.getByText(/The prompt has no script fields/)).toBeInTheDocument();
		await userEvent.click(screen.getAllByRole('button', { name: 'Copy prompt' })[0]);
		const copied = mocks.writeText.mock.calls[0][0] as string;
		expect(copied).toMatch(/^Make one ResticHub profile\./);
		expect(copied).toContain('The field scripts is not available.');
		expect(copied).not.toContain('interpreter (');
	});

	it('a viewer gets no import form', () => {
		session.role = 'viewer';
		render(ProfileImport, { onopen: vi.fn() });
		expect(screen.getByText('Your role cannot create a profile.')).toBeInTheDocument();
		expect(document.getElementById('import-yaml')).toBeNull();
	});
});

describe('AC-PF-14 the prompt and the error report', () => {
	it('ac_pf_14_the_prompt_takes_the_task_and_nothing_stores_it', async () => {
		const setItem = vi.spyOn(Storage.prototype, 'setItem');
		render(ProfileImport, { onopen: vi.fn() });
		await userEvent.type(screen.getByLabelText('Task'), 'Back up /srv/www');
		await userEvent.click(screen.getAllByRole('button', { name: 'Copy prompt' })[0]);
		const copied = mocks.writeText.mock.calls[0][0] as string;
		expect(copied).toContain('kind: parameter');
		expect(copied.endsWith('Task:\nBack up /srv/www')).toBe(true);
		expect(setItem).not.toHaveBeenCalled();
		setItem.mockRestore();
	});

	it('ac_pf_14_copy_errors_leaves_out_the_values_of_the_document', async () => {
		const marker = 'MARKER_51c2';
		mocks.validateProfileImport.mockRejectedValue(
			problem({
				title: `unknown field ${marker}`,
				field: `profile.${marker.toLowerCase()}`,
				reason: 'yaml_unknown_field',
				line: 2,
				column: 3
			})
		);
		render(ProfileImport, { onopen: vi.fn() });
		setYaml(`format: restichub/profile/v1\n  ${marker.toLowerCase()}: 1\n`);
		await userEvent.click(screen.getByRole('button', { name: 'Check' }));
		await userEvent.click(await screen.findByRole('button', { name: 'Copy errors' }));
		const copied = mocks.writeText.mock.calls[0][0] as string;
		expect(copied).toContain('Line 2, column 3');
		expect(copied).toContain('reason: yaml_unknown_field');
		expect(copied.toLowerCase()).not.toContain(marker.toLowerCase());
		expect(mocks.pushToast).toHaveBeenCalledWith('success', 'Errors copied');
	});

	it('ac_pf_14_a_refused_copy_shows_an_error', async () => {
		mocks.writeText.mockRejectedValue(new Error('denied'));
		render(ProfileImport, { onopen: vi.fn() });
		await userEvent.click(screen.getAllByRole('button', { name: 'Copy prompt' })[0]);
		expect(mocks.pushToast).toHaveBeenCalledWith('danger', expect.stringMatching(/did not let/));
	});
});
