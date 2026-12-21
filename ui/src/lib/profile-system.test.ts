/*
 * The systems of a profile come from its paths (FR-PF-14, AC-PF-15).
 */
import { describe, expect, it } from 'vitest';
import {
	hostSystem,
	hostSystemReason,
	pathSystems,
	systemChoice,
	systemsText
} from './profile-system.ts';

describe('the systems of a profile', () => {
	it('ac_pf_15_a_path_for_all_systems_gives_each_system', () => {
		const paths = { all: ['/srv'], windows: ['C:\\Data'], linux: [], macos: [] };
		expect(pathSystems(paths)).toEqual(['windows', 'linux', 'macos']);
		expect(systemChoice(paths)).toBe('several');
		expect(systemsText(paths)).toBe('All systems');
	});

	it('ac_pf_15_the_lists_of_the_systems_give_their_systems', () => {
		expect(systemChoice({ all: [], windows: ['C:\\Data'], linux: [' '], macos: [] })).toBe(
			'windows'
		);
		const two = { all: [], windows: ['C:\\Data'], linux: ['/srv'], macos: [] };
		expect(systemChoice(two)).toBe('several');
		expect(systemsText(two)).toBe('Windows, Linux');
		expect(systemChoice({ all: [], windows: [], linux: [], macos: [] })).toBe('');
		expect(systemChoice(undefined)).toBe('');
	});

	it('ac_pf_15_reads_the_os_of_a_host_as_the_control_plane_does', () => {
		expect(hostSystem('Windows')).toBe('windows');
		expect(hostSystem('darwin')).toBe('macos');
		expect(hostSystem('freebsd')).toBeNull();
	});

	it('ac_pf_15_names_why_a_host_of_another_system_does_not_fit', () => {
		const windows = { windows: ['C:\\Data'] };
		expect(hostSystemReason({ os: 'linux' }, windows)).toBe('The profile is for Windows only');
		expect(hostSystemReason({ os: 'windows' }, windows)).toBeNull();
		expect(hostSystemReason({ os: '' }, windows)).toBeNull();
		expect(hostSystemReason({ os: 'linux' }, { all: [] })).toBeNull();
	});
});
