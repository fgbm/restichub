/*
 * A save-time warning of a profile reads as a sentence, not as the codes of the control plane
 * (FR-PF-05).
 */
import { describe, expect, it } from 'vitest';
import { mismatchText, warningText } from './profile-warnings.ts';

describe('the text of a profile warning', () => {
	it('fr_pf_05_names_the_system_without_paths', () => {
		expect(warningText({ field: 'paths', reason: 'empty', os: 'macos' })).toBe(
			'The profile has no paths for macOS. The backup fails on a host with macOS.'
		);
	});

	it('fr_pf_05_names_the_system_without_vss', () => {
		const warning = { field: 'options.use_fs_snapshot', reason: 'unsupported', os: 'linux' };
		expect(warningText(warning)).toBe(
			'VSS is not available on Linux. The backup fails on a host with Linux.'
		);
	});

	it('fr_pf_05_names_the_section_that_uses_a_host_label', () => {
		expect(warningText({ field: 'tags[0]', reason: 'unknown' })).toBe(
			'The section "Tags" uses a host label. The job fails on a host that does not have this label.'
		);
	});

	it('fr_pf_05_shows_the_reason_of_another_warning', () => {
		expect(warningText({ field: 'options', reason: 'incompatible' })).toBe(
			'The installed restic does not support this option.'
		);
	});
});

describe('the text of a profile that does not fit a host', () => {
	it('fr_sc_11_names_the_missing_paths', () => {
		expect(mismatchText('paths', 'empty')).toBe(
			'The profile has no paths for the system of the host.'
		);
	});

	it('fr_sc_11_names_the_section_and_the_reason', () => {
		expect(mismatchText('options.use_fs_snapshot', 'unsupported')).toBe(
			'Backup options: The target host does not support this setting.'
		);
		expect(mismatchText('scripts[0]', 'server_scripts_disabled')).toBe(
			'Scripts on the host: The host did not turn on the trust mode for scripts.'
		);
	});

	it('fr_sc_11_shows_the_reason_alone_outside_the_sections', () => {
		expect(mismatchText('agent_id', 'incompatible')).toBe(
			'The installed restic does not support this option.'
		);
	});
});
