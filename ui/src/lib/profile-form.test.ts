/*
 * The model of the profile editor: tags, summaries, the retention preview and the request
 * (FR-PF-01, FR-PF-04, ADR-0039).
 */
import { describe, expect, it } from 'vitest';
import type { Profile } from '#lib/api/index.ts';
import {
	PRESETS,
	draftFromProfile,
	emptyDraft,
	enabledCount,
	keptCount,
	lockedSystems,
	parseWithin,
	previewRetention,
	settingsOf,
	summarize,
	withSystem
} from './profile-form';

function stored(overrides: Partial<Profile> = {}): Profile {
	return {
		id: 'p_1',
		name: 'web',
		paths: { all: ['/etc'], windows: ['C:\\Data'], linux: ['/srv'], macos: [] },
		excludes: ['*.tmp'],
		exclude_files: [],
		tags: ['web', 'nightly'],
		options: {
			use_fs_snapshot: true,
			one_file_system: true,
			exclude_caches: false,
			limit_upload_kib: 0,
			limit_download_kib: 0
		},
		scripts: [],
		retention: null,
		check: null,
		created_at: '2026-01-01T00:00:00Z',
		updated_at: '2026-01-01T00:00:00Z',
		...overrides
	} as Profile;
}

function withRules(rules: Partial<ReturnType<typeof emptyDraft>>) {
	return {
		...emptyDraft(),
		keepLast: '0',
		keepDaily: '0',
		keepWeekly: '0',
		keepMonthly: '0',
		...rules
	};
}

describe('parseWithin', () => {
	it('reads the restic period format', () => {
		expect(parseWithin('1y2m7d3h')).toEqual({ y: 1, m: 2, d: 7, h: 3 });
		expect(parseWithin('30d')).toEqual({ y: 0, m: 0, d: 30, h: 0 });
	});

	it('rejects text that is not a period', () => {
		expect(parseWithin('3 weeks')).toBeNull();
		expect(parseWithin('')).toBeNull();
	});
});

describe('previewRetention', () => {
	it('keeps the N newest snapshots for keep-last', () => {
		const preview = previewRetention(withRules({ keepLast: '3' }));
		expect(keptCount(preview)).toBe(3);
	});

	it('counts days that hold snapshots, one snapshot for each day', () => {
		const preview = previewRetention(withRules({ keepDaily: '7' }));
		expect(keptCount(preview)).toBe(7);
	});

	it('keeps the snapshots of a period counted from the newest snapshot', () => {
		const preview = previewRetention(withRules({ keepWithin: '1d' }));
		expect(keptCount(preview)).toBe(2);
		expect(preview.withinInvalid).toBe(false);
	});

	it('marks a bad period and keeps nothing for it', () => {
		const preview = previewRetention(withRules({ keepWithin: 'soon', keepLast: '1' }));
		expect(preview.withinInvalid).toBe(true);
		expect(keptCount(preview)).toBe(1);
	});

	it('keeps a snapshot with a protected tag', () => {
		const preview = previewRetention(withRules({ keepTags: ['before-upgrade'] }));
		expect(keptCount(preview)).toBe(1);
		expect(preview.tagged.size).toBe(1);
	});

	it('adds the rules together', () => {
		const one = keptCount(previewRetention(withRules({ keepLast: '3' })));
		const both = keptCount(previewRetention(withRules({ keepLast: '3', keepWeekly: '2' })));
		expect(both).toBeGreaterThan(one);
	});

	it('keeps all when no rule is set or the policy is off', () => {
		const none = previewRetention(withRules({}));
		expect(none.keepsAll).toBe(true);
		expect(keptCount(none)).toBe(none.total);
		const off = previewRetention({
			...withRules({ keepLast: '3' }),
			enabled: { ...emptyDraft().enabled, retention: false }
		});
		expect(keptCount(off)).toBe(off.total);
	});

	it('has the standard preset keep more than the minimum preset', () => {
		const small = keptCount(previewRetention(withRules(PRESETS.small)));
		const standard = keptCount(previewRetention(withRules(PRESETS.standard)));
		expect(standard).toBeGreaterThan(small);
	});
});

describe('summarize', () => {
	const none = { before: 0, after: 0 };

	it('describes a new profile with its warnings', () => {
		const sums = summarize(emptyDraft(), none);
		expect(sums.basics.state).toBe('warn');
		expect(sums.paths).toEqual({ state: 'warn', text: 'No paths set' });
		expect(sums.excludes).toEqual({ state: 'off', text: 'Off' });
		expect(sums.limits.text).toBe('no progress: server default · longest time: server default');
		expect(
			summarize(emptyDraft(), none, { stall_timeout_minutes: 30, max_duration_minutes: 90 }).limits
				.text
		).toBe('no progress 30m (default) · at most 1h 30m (default)');
	});

	it('sums up a stored profile', () => {
		const draft = draftFromProfile(
			stored({
				retention: { keep_last: 3, keep_daily: 7, keep_within: '30d', keep_tags: ['keep'] },
				check: { read_data_subset: '5%' }
			})
		);
		const sums = summarize(draft, { before: 1, after: 2 });
		expect(sums.basics.text).toBe('web');
		expect(sums.paths.text).toBe('all systems: 1 · Windows: 1 · Linux: 1');
		expect(sums.excludes.text).toBe('1 pattern');
		expect(sums.tags.text).toBe('web · nightly');
		expect(sums.options.text).toBe('VSS · stay on one file system');
		expect(sums.retention.text).toBe('last 3 · by day 7 · all for 30d · tags: keep');
		expect(sums.check.text).toBe('read 5% of the data');
		expect(sums.scripts.state).toBe('off');
	});

	it('fr_pf_09_sums_up_the_declared_parameters', () => {
		const draft = emptyDraft();
		expect(summarize(draft, none).parameters).toEqual({
			state: 'off',
			text: 'No parameters'
		});
		draft.parameters = [
			{ key: 1, name: 'pg_dir', kind: 'text', required: true, defaultValue: '', description: '' },
			{
				key: 2,
				name: 'app_name',
				kind: 'text',
				required: false,
				defaultValue: '',
				description: ''
			},
			{
				key: 3,
				name: 'pg_password',
				kind: 'secret',
				required: true,
				defaultValue: '',
				description: ''
			}
		];
		expect(summarize(draft, none).parameters).toEqual({
			state: 'on',
			text: '3 parameters · 2 texts · 1 secret'
		});
	});

	it('warns when retention is on without a rule', () => {
		const draft = withRules({});
		expect(summarize(draft, none).retention).toEqual({
			state: 'warn',
			text: 'No rules: nothing is deleted'
		});
	});

	it('counts the sections that are on', () => {
		const draft = draftFromProfile(stored());
		expect(enabledCount(summarize(draft, none))).toEqual({ on: 6, total: 10 });
	});
});

describe('settingsOf', () => {
	const context = { canEditScripts: true, existing: null };

	it('sends the empty value of a switched-off section', () => {
		const draft = { ...draftFromProfile(stored()) };
		draft.enabled = { ...draft.enabled, tags: false, options: false };
		const settings = settingsOf(draft, context);
		expect(settings.tags).toEqual([]);
		expect(settings.options.use_fs_snapshot).toBe(false);
		expect(settings.retention).toBeNull();
		expect(settings.check).toBeNull();
	});

	it('omits an empty limit field and sends the entered minutes', () => {
		const draft = emptyDraft();
		const empty = settingsOf(draft, context).options;
		expect(empty.stall_timeout_minutes).toBeUndefined();
		expect(empty.max_duration_minutes).toBeUndefined();
		draft.stallMinutes = '15';
		draft.maxDurationHours = '3';
		expect(settingsOf(draft, context).options).toMatchObject({
			stall_timeout_minutes: 15,
			max_duration_minutes: 180
		});
		draft.stallMinutes = '0';
		expect(settingsOf(draft, context).options.stall_timeout_minutes).toBe(0);
		draft.maxDurationHours = '1.5';
		expect(settingsOf(draft, context).options.max_duration_minutes).toBe(90);
		draft.maxDurationHours = '0';
		expect(settingsOf(draft, context).options.max_duration_minutes).toBe(0);
	});

	it('keeps the stored scripts of an Operator', () => {
		const existing = stored({
			scripts: [{ name: 'S' } as never]
		});
		const settings = settingsOf(draftFromProfile(existing), {
			canEditScripts: false,
			existing
		});
		expect(settings.scripts).toEqual(existing.scripts);
	});

	it('round-trips a retention policy', () => {
		const retention = {
			keep_last: 3,
			keep_hourly: 0,
			keep_daily: 7,
			keep_weekly: 4,
			keep_monthly: 0,
			keep_yearly: 0,
			keep_within: '',
			keep_tags: ['keep'],
			group_by: ['host' as const],
			filter: { hosts: ['web-*'], tags: ['db'], paths: [] }
		};
		const existing = stored({ retention });
		expect(
			settingsOf(draftFromProfile(existing), { canEditScripts: true, existing }).retention
		).toEqual(retention);
	});

	it('fr_pf_09_sends_the_declared_parameters_and_leaves_the_empty_row_out', () => {
		const draft = draftFromProfile(
			stored({
				parameters: [
					{
						name: 'pg_dir',
						kind: 'text',
						required: true,
						default_value: '/var/backups/pg',
						description: ' Directory of the dumps ',
						hidden: false
					},
					{
						name: 'pg_password',
						kind: 'secret',
						required: true,
						default_value: null,
						description: null,
						hidden: false
					}
				]
			})
		);
		draft.parameters = [...draft.parameters, { ...draft.parameters[0], key: 999, name: '' }];
		expect(settingsOf(draft, context).parameters).toEqual([
			{
				name: 'pg_dir',
				kind: 'text',
				required: true,
				default_value: '/var/backups/pg',
				description: 'Directory of the dumps'
			},
			{
				name: 'pg_password',
				kind: 'secret',
				required: true,
				default_value: undefined,
				description: undefined
			}
		]);
	});

	it('fr_pf_09_drops_the_default_of_a_parameter_that_became_a_secret', () => {
		const draft = emptyDraft();
		draft.parameters = [
			{
				key: 1,
				name: 'pg_password',
				kind: 'secret',
				required: true,
				defaultValue: 'x',
				description: ''
			}
		];
		expect(settingsOf(draft, context).parameters[0].default_value).toBeUndefined();
	});

	it('ac_ag_14_maps_the_low_priority_between_the_draft_and_the_request', () => {
		const low = draftFromProfile(stored({ options: { priority: 'low' } as Profile['options'] }));
		expect(low.lowPriority).toBe(true);
		expect(low.enabled.options).toBe(true);
		expect(settingsOf(low, context).options.priority).toBe('low');
		const normal = draftFromProfile(stored());
		expect(normal.lowPriority).toBe(false);
		expect(settingsOf(normal, context).options.priority).toBe('normal');
	});

	it('ac_ag_14_a_switched_off_options_section_sends_the_normal_priority', () => {
		const draft = draftFromProfile(stored({ options: { priority: 'low' } as Profile['options'] }));
		draft.enabled.options = false;
		expect(settingsOf(draft, context).options.priority).toBe('normal');
	});

	it('fills a new draft with the server defaults and shows the stored limits', () => {
		const defaults = { stall_timeout_minutes: 60, max_duration_minutes: 2880 };
		const fresh = emptyDraft(defaults);
		expect(fresh.stallMinutes).toBe('60');
		expect(fresh.maxDurationHours).toBe('48');
		expect(emptyDraft().stallMinutes).toBe('');
		const draft = draftFromProfile(
			stored({
				options: { stall_timeout_minutes: 30, max_duration_minutes: 0 } as Profile['options']
			})
		);
		expect(draft.stallMinutes).toBe('30');
		expect(draft.maxDurationHours).toBe('0');
	});
});

describe('the system of the draft', () => {
	it('ac_pf_15_a_stored_profile_opens_with_the_system_of_its_paths', () => {
		expect(draftFromProfile(stored()).system).toBe('several');
		const windows = { all: [], windows: ['C:\\Data'], linux: [], macos: [] };
		expect(draftFromProfile(stored({ paths: windows })).system).toBe('windows');
		expect(emptyDraft().system).toBe('');
	});

	it('ac_pf_15_the_paths_move_to_the_new_system', () => {
		const draft = withSystem(
			{ ...emptyDraft(), system: 'windows', pathsWindows: 'C:\\Data' },
			'linux'
		);
		expect(draft).toMatchObject({ system: 'linux', pathsWindows: '', pathsLinux: 'C:\\Data' });
		const several = withSystem(draft, 'several');
		expect(several).toMatchObject({ system: 'several', pathsAll: '', pathsLinux: 'C:\\Data' });
	});

	it('ac_pf_15_one_system_takes_the_paths_for_all_systems', () => {
		const draft = {
			...emptyDraft(),
			system: 'several' as const,
			pathsAll: '/data',
			pathsLinux: '/srv'
		};
		expect(lockedSystems(draft)).toEqual(['windows', 'macos']);
		expect(withSystem(draft, 'linux')).toMatchObject({
			system: 'linux',
			pathsAll: '',
			pathsLinux: '/data\n/srv'
		});
		expect(lockedSystems({ ...draft, system: 'linux' })).toEqual([]);
	});
});
