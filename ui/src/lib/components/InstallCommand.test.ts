import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '#lib/api/index.ts';
import InstallCommand from './InstallCommand.svelte';

const mocks = vi.hoisted(() => ({ getHostInstallation: vi.fn() }));

vi.mock('#lib/api/index.ts', async (importOriginal) => {
	const actual = await importOriginal<typeof import('#lib/api/index.ts')>();
	return {
		...actual,
		service: { ...actual.service, getHostInstallation: mocks.getHostInstallation }
	};
});

describe('InstallCommand', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.getHostInstallation.mockResolvedValue({ restic_source: 'github' });
	});

	it('ac_in_04 shows one command for each operating system', async () => {
		const user = userEvent.setup();
		render(InstallCommand, { token: 're_x' });

		expect(await screen.findByRole('tab', { name: 'Linux' })).toHaveAttribute(
			'aria-selected',
			'true'
		);
		expect(screen.getByRole('code')).toHaveTextContent(
			`curl -fsSL ${location.origin}/download/agent-install.sh | sudo sh -s -- --url ${location.origin} --token re_x --restic-source github`
		);

		await user.click(screen.getByRole('tab', { name: 'Windows' }));
		expect(screen.getByRole('code')).toHaveTextContent(
			/agent-install\.ps1.* --token re_x --restic-source github$/
		);
	});

	it('ac_in_04 gives the package and its command for an installation by hand', async () => {
		const user = userEvent.setup();
		render(InstallCommand, { token: 're_x' });

		await user.click(await screen.findByRole('button', { name: 'Install by hand' }));
		expect(screen.getByRole('link', { name: 'x86_64' })).toHaveAttribute(
			'href',
			'/download/restichub-agent-linux-amd64.tar.gz'
		);
		expect(screen.getByRole('link', { name: 'arm64' })).toHaveAttribute(
			'href',
			'/download/restichub-agent-linux-arm64.tar.gz'
		);
		expect(screen.getAllByRole('code')[1]).toHaveTextContent(
			`sudo ./restichub-agent register --url ${location.origin} --token re_x`
		);
	});

	it('ac_in_11 shows the restic source of the organization', async () => {
		mocks.getHostInstallation.mockResolvedValue({ restic_source: 'control_plane' });
		render(InstallCommand, { token: 're_x', force: true, os: 'windows' });

		expect(await screen.findByRole('tab', { name: 'Windows' })).toHaveAttribute(
			'aria-selected',
			'true'
		);
		expect(screen.getByRole('code')).toHaveTextContent(
			/ --token re_x --force --restic-source control-plane$/
		);
	});

	it('ac_in_11 shows no command when the setting is not known', async () => {
		const user = userEvent.setup();
		mocks.getHostInstallation.mockRejectedValueOnce(
			new ApiError({ status: 500, code: 'not_in_the_catalog', title: 'The server failed' })
		);
		render(InstallCommand, { token: 're_x' });

		expect(await screen.findByText('The server failed')).toBeInTheDocument();
		expect(screen.queryByRole('code')).not.toBeInTheDocument();
		await user.click(screen.getByRole('button', { name: 'Retry' }));
		expect(await screen.findByRole('code')).toBeInTheDocument();
	});
});
