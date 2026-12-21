import { describe, expect, it } from 'vitest';
import { hostOs, installCommand, registerCommand } from './install-command';

const origin = 'https://backup.example.com';

describe('ac_in_04 the install commands', () => {
	it('ac_in_04_hold_the_address_and_the_token', () => {
		const options = { origin, token: 're_x', resticSource: 'github' } as const;
		expect(installCommand('linux', options)).toBe(
			'curl -fsSL https://backup.example.com/download/agent-install.sh | sudo sh -s -- --url https://backup.example.com --token re_x --restic-source github'
		);
		expect(installCommand('windows', options)).toBe(
			"[Net.ServicePointManager]::SecurityProtocol = 'Tls12'; & ([scriptblock]::Create((iwr -UseBasicParsing https://backup.example.com/download/agent-install.ps1).Content)) --url https://backup.example.com --token re_x --restic-source github"
		);
	});

	it('ac_in_04_a_new_registration_has_the_force_option', () => {
		const options = { origin, token: 're_x', force: true, resticSource: 'github' } as const;
		for (const os of ['linux', 'windows'] as const) {
			expect(installCommand(os, options)).toContain(' --token re_x --force ');
			expect(registerCommand(os, options)).toContain(' --token re_x --force ');
		}
	});

	it('ac_in_11_hold_the_selected_restic_source', () => {
		const options = { origin, token: 're_x', resticSource: 'control_plane' } as const;
		for (const os of ['linux', 'windows'] as const) {
			expect(installCommand(os, options)).toMatch(/ --restic-source control-plane$/);
			expect(registerCommand(os, options)).toMatch(/ --restic-source control-plane$/);
		}
	});

	it('ac_in_09_an_upgrade_has_no_token', () => {
		expect(installCommand('linux', { origin, resticSource: 'control_plane' })).toMatch(
			/ -- --url https:\/\/backup\.example\.com --restic-source control-plane$/
		);
	});

	it('gives the package commands of each operating system', () => {
		const options = { origin, token: 're_x', resticSource: 'github' } as const;
		expect(registerCommand('linux', options)).toMatch(/^sudo \.\/restichub-agent register --url /);
		expect(registerCommand('windows', options)).toMatch(
			/^\.\\restichub-agent\.exe register --url /
		);
	});

	it('takes the operating system of a host', () => {
		expect(hostOs('windows')).toBe('windows');
		expect(hostOs('linux')).toBe('linux');
	});
});
