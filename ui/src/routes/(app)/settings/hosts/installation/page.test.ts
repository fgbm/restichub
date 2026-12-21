import { render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '#lib/api/index.ts';
import Installation from './+page.svelte';

const mocks = vi.hoisted(() => ({
	getHostInstallation: vi.fn(),
	updateHostInstallation: vi.fn(),
	pushToast: vi.fn()
}));

vi.mock('#lib/stores/toasts.svelte.ts', () => ({ pushToast: mocks.pushToast }));

vi.mock('#lib/api/index.ts', async (importOriginal) => {
	const actual = await importOriginal<typeof import('#lib/api/index.ts')>();
	return {
		...actual,
		service: {
			...actual.service,
			getHostInstallation: mocks.getHostInstallation,
			updateHostInstallation: mocks.updateHostInstallation
		}
	};
});

describe('ac_in_11 the agent installation settings', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.getHostInstallation.mockResolvedValue({ restic_source: 'github' });
		mocks.updateHostInstallation.mockImplementation(async (request: unknown) => request);
	});

	it('ac_in_11 turns the download from the control plane on', async () => {
		const user = userEvent.setup();
		render(Installation);

		const control = await screen.findByRole('switch');
		expect(control).toHaveAttribute('aria-checked', 'false');
		await user.click(control);
		await user.click(screen.getByRole('button', { name: 'Save' }));

		await waitFor(() =>
			expect(mocks.updateHostInstallation).toHaveBeenCalledWith({ restic_source: 'control_plane' })
		);
		expect(mocks.pushToast).toHaveBeenCalledWith('success', 'The setting is saved.');
	});

	it('ac_in_11 turns the download from the control plane off', async () => {
		const user = userEvent.setup();
		mocks.getHostInstallation.mockResolvedValue({ restic_source: 'control_plane' });
		render(Installation);

		const control = await screen.findByRole('switch');
		expect(control).toHaveAttribute('aria-checked', 'true');
		await user.click(control);
		await user.click(screen.getByRole('button', { name: 'Save' }));

		await waitFor(() =>
			expect(mocks.updateHostInstallation).toHaveBeenCalledWith({ restic_source: 'github' })
		);
	});

	it('shows the error of a save', async () => {
		const user = userEvent.setup();
		mocks.updateHostInstallation.mockRejectedValue(
			new ApiError({ status: 500, code: 'not_in_the_catalog', title: 'The server failed' })
		);
		render(Installation);

		await screen.findByRole('switch');
		await user.click(screen.getByRole('button', { name: 'Save' }));
		expect(await screen.findByText('The server failed')).toBeInTheDocument();
		expect(mocks.pushToast).not.toHaveBeenCalled();
	});

	it('shows no switch when the setting is not known', async () => {
		mocks.getHostInstallation.mockRejectedValue(
			new ApiError({ status: 403, code: 'not_in_the_catalog', title: 'No access' })
		);
		render(Installation);

		expect(await screen.findByText('No access')).toBeInTheDocument();
		expect(screen.queryByRole('switch')).not.toBeInTheDocument();
		expect(screen.queryByRole('button', { name: 'Save' })).not.toBeInTheDocument();
	});
});
