/*
 * Where a field of a profile is in the editor, and the texts of the defects that the control plane
 * reports for it: at a save (FR-PF-05) and for the host of a plan (FR-SC-11).
 */
import type { ProfileWarning } from '#lib/api/index.ts';
import { t, tErrorReason } from '#lib/i18n/index.ts';
import type { MessageKey } from '#lib/i18n/index.ts';
import type { SummaryKey } from '#lib/profile-form.ts';

export const SECTION_TITLES: Record<SummaryKey, MessageKey> = {
	basics: 'pe.section.basics',
	paths: 'pe.section.paths',
	excludes: 'pe.section.excludes',
	tags: 'profiles.tags',
	options: 'pe.section.options',
	retention: 'profiles.retention',
	check: 'pe.section.check',
	scripts: 'pe.section.scripts',
	parameters: 'pe.section.parameters',
	limits: 'pe.section.limits'
};

// The first prefix of a field decides.
const FIELD_SECTIONS: [string, SummaryKey][] = [
	['name', 'basics'],
	['paths', 'paths'],
	['excludes', 'excludes'],
	['exclude_files', 'excludes'],
	['tags', 'tags'],
	['options.stall', 'limits'],
	['options.max', 'limits'],
	['options', 'options'],
	['retention', 'retention'],
	['check', 'check'],
	['scripts', 'scripts'],
	['parameters', 'parameters']
];

const OS_NAMES: Record<string, MessageKey> = {
	windows: 'profiles.pathsWindows',
	linux: 'profiles.pathsLinux',
	macos: 'profiles.pathsMacos'
};

export function profileSection(field: string): SummaryKey | undefined {
	return FIELD_SECTIONS.find(([prefix]) => field.startsWith(prefix))?.[1];
}

export function profileSectionTitle(field: string): string | undefined {
	const section = profileSection(field);
	return section && t(SECTION_TITLES[section]);
}

export function warningText(warning: ProfileWarning): string {
	const os = warning.os ? t(OS_NAMES[warning.os]) : '';
	if (warning.field === 'paths' && warning.reason === 'empty') {
		return t('profiles.warning.noPaths', { os });
	}
	if (warning.field === 'options.use_fs_snapshot' && warning.reason === 'unsupported') {
		return t('profiles.warning.vss', { os });
	}
	// The save-time compile has no host, so a host label is the only unknown value that passes it.
	if (warning.reason === 'unknown') {
		return t('profiles.warning.label', { section: profileSectionTitle(warning.field) ?? '' });
	}
	return tErrorReason(warning.reason) ?? t('error.field');
}

/** Why the profile does not compile for the host of a plan. */
export function mismatchText(field: string, reason: string | undefined): string {
	if (field === 'paths' && reason === 'empty') return t('profiles.mismatch.noPaths');
	const text = tErrorReason(reason) ?? t('error.field');
	const section = profileSectionTitle(field);
	return section ? `${section}: ${text}` : text;
}
