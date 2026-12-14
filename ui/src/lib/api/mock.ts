/*
 * In-memory mock of the API service. Development and tests use it only.
 *
 * The module holds the same functions as the real service, so a screen does not
 * know which one it uses. The tenant functions are the planned API of issue #20.
 */
import { ApiError } from './errors';
import { filterSnapshots, inRange, listDirectory, makeSnapshots } from './mock-restore';
import { MockAlerts } from './mock-alerts';
import { MockScripts } from './mock-scripts';
import {
	docsAgents,
	docsAudit,
	docsJobs,
	docsMemberships,
	docsMode,
	docsPlans,
	docsProfiles,
	docsRepositories,
	docsSetupMode,
	docsTenants
} from './mock-docs';
import type {
	About,
	Agent,
	AgentListResponse,
	AgentQuery,
	HostInstallation,
	HostState,
	AlertListResponse,
	HostParameters,
	HostParameterRow,
	ParameterValueDef,
	AlertQuery,
	AlertRule,
	ApiToken,
	ApiTokenCreated,
	AuditPage,
	AuditQuery,
	AuditRecord,
	ChangePasswordRequest,
	ChannelList,
	ChannelSaved,
	ChannelTestResult,
	CreateApiTokenRequest,
	CreateChannelRequest,
	Dashboard,
	EditAgentRequest,
	CreateEnrollmentTokenRequest,
	CreateJobTemplateRequest,
	CreatePlatformUserRequest,
	CreateScriptTemplateRequest,
	CreateSecretRequest,
	CreatePlanRequest,
	CreateProfileRequest,
	CreateRepositoryRequest,
	CreateTenantRequest,
	CreateUserRequest,
	EnrollmentToken,
	ReplaceAgentResponse,
	EnrollmentTokenCreated,
	EnrollmentTokenQuery,
	Instance,
	Job,
	JobActionRequest,
	JobDetail,
	JobListResponse,
	JobLimitDefaults,
	JobLogPage,
	JobLogQuery,
	JobGroup,
	JobQuery,
	JobKind,
	JobStatus,
	JobTemplate,
	LsQueryRequest,
	LsView,
	Maintenance,
	MaintenanceTask,
	Me,
	MembershipInput,
	NextRunsResponse,
	Plan,
	PlanResponse,
	PlatformUser,
	PlatformUserRecord,
	PreviewRequest,
	PreviewResponse,
	PreviewScheduleRequest,
	Profile,
	ProfileImportResponse,
	ProfileResponse,
	Repository,
	ResetPasswordRequest,
	RestoreRequest,
	SchedulePreviewResponse,
	ScriptDef,
	ScriptTemplate,
	Secret,
	SetRoleRequest,
	SetupRequest,
	SetupStatus,
	SignInRequest,
	SnapshotsParams,
	SnapshotsQuery,
	SnapshotsView,
	Tenant,
	TenantAccess,
	UpdateAccountRequest,
	UpdateAlertRulesRequest,
	UpdateChannelRequest,
	UpdateJobTemplateRequest,
	UpdateScriptTemplateRequest,
	UpdatePlanRequest,
	UpdateMaintenanceRequest,
	UpdateProfileRequest,
	UpdateRepositoryRequest,
	UpdateUserRequest,
	UsageView,
	User
} from './types';

import { nextRunsFromCron } from '#lib/schedule.ts';
// The examples come straight from their files: the import model reaches the service, which loads
// this mock with a top-level await.
import EXAMPLE_FILES from '../examples/profile.yaml?raw';
import EXAMPLE_SCRIPT from '../examples/profile-script.yaml?raw';
import { detailOf, logPageOf, SCRIPTED_PLAN } from './mock-jobs';

const REDACTED = '<redacted>';

function iso(minutesAgo: number): string {
	return new Date(Date.now() - minutesAgo * 60_000).toISOString();
}

/// The next fire time of a plan, from its cron and time zone (FR-SC-01).
function nextFireTime(cron: string, timeZone: string): string {
	return nextRunsFromCron(cron, timeZone, 1)[0] ?? new Date(Date.now() + 60 * 60_000).toISOString();
}

/// The paths of a profile or a draft for one operating system: `all` plus the paths of that system.
function pathsForOs(
	profile: { paths?: { all?: string[]; windows?: string[]; linux?: string[]; macos?: string[] } },
	os: string
): string[] {
	const paths = profile.paths ?? { all: [], windows: [], linux: [], macos: [] };
	const extra =
		os === 'windows'
			? (paths.windows ?? [])
			: os === 'linux'
				? (paths.linux ?? [])
				: (paths.macos ?? []);
	return [...(paths.all ?? []), ...extra];
}

/// The save-time warnings of the mock (FR-PF-05). The VSS flag is a warning for a non-Windows
/// target, not a refusal.
function warningsFor(profile: Profile): { field: string; reason: string; os?: string }[] {
	const warnings: { field: string; reason: string; os?: string }[] = [];
	if (profile.options?.use_fs_snapshot) {
		warnings.push({ field: 'options.use_fs_snapshot', reason: 'unsupported', os: 'linux' });
		warnings.push({ field: 'options.use_fs_snapshot', reason: 'unsupported', os: 'macos' });
	}
	return warnings;
}

/// A problem error that the UI reads as an API problem, the way the HTTP client does.
function problemError(code: string, field: string, reason: string): Error {
	return Object.assign(new Error(`${field}: ${reason}`), {
		problem: {
			type: 'about:blank',
			title: 'Bad Request',
			status: 400,
			code,
			request_id: '',
			field,
			reason
		}
	});
}

// The mock starts without an agent. A review capture sets this storage key to see a filled list.
const SAMPLE_AGENTS_KEY = 'restichub.mock.agents';
const ENROLL_SOON_KEY = 'restichub.mock.enroll';

// The mock starts without a profile. A review capture sets this storage key to see a filled list.
const SAMPLE_PROFILES_KEY = 'restichub.mock.profiles';

// The mock starts without a repository. A review capture or an e2e test sets this storage key to
// see initialized repositories on the Restore screen.
const SAMPLE_REPOSITORIES_KEY = 'restichub.mock.repositories';

// The mock starts without a plan. A review capture or an e2e test sets this storage key to see a
// filled list.
const SAMPLE_PLANS_KEY = 'restichub.mock.plans';

// A review capture or an e2e test sets this storage key, besides the profile and the plan keys, to
// see a profile with scripts, its plan and a finished job with a log for each step (FR-HK-11).
const SAMPLE_SCRIPTS_KEY = 'restichub.mock.scripts';

// A review capture sets this storage key, besides the profile and the repository keys, to see a
// profile on each backend kind: S3, REST and a local path.
const SAMPLE_BACKENDS_KEY = 'restichub.mock.backends';

function backendsSample(): boolean {
	return (
		typeof localStorage !== 'undefined' && localStorage.getItem(SAMPLE_BACKENDS_KEY) === 'sample'
	);
}

function scriptsSample(): boolean {
	return (
		typeof localStorage !== 'undefined' && localStorage.getItem(SAMPLE_SCRIPTS_KEY) === 'sample'
	);
}
// A review capture or an e2e test sets this storage key to drive the mock as a Platform Admin
// without a membership. The sign-in then survives a full page load, so a direct visit to an
// address keeps the session, the way a session cookie does.
const SESSION_KEY = 'restichub.mock.session';
const PLATFORM_ADMIN_NO_ORG = 'platform-admin-no-org';
const SESSION_SIGNED_IN_KEY = 'restichub.mock.session.signed-in';

function platformAdminNoOrg(): boolean {
	return (
		typeof localStorage !== 'undefined' &&
		localStorage.getItem(SESSION_KEY) === PLATFORM_ADMIN_NO_ORG
	);
}

function makeAgents(): Agent[] {
	if (docsMode()) return docsAgents();
	if (typeof localStorage === 'undefined' || localStorage.getItem(SAMPLE_AGENTS_KEY) !== 'sample') {
		return [];
	}
	const agent = (
		id: string,
		hostname: string,
		os: string,
		arch: string,
		version: string,
		seen: number,
		options: {
			status?: Agent['status'];
			versionStatus?: Agent['version_status'];
			protocol?: string;
			expiresInMinutes?: number;
			rotatedMinutesAgo?: number | null;
			waiting?: boolean;
			duplicateOf?: { id: string; hostname: string; isOlder: boolean; lastSeenMinutes: number };
			createdMinutesAgo?: number;
			oldCertificateMinutesAgo?: number;
			labels?: string[];
		} = {}
	): Agent => ({
		id,
		hostname,
		os,
		arch,
		agent_version: version,
		restic_version: '0.19.0',
		labels: options.labels ?? [],
		status: options.status ?? 'active',
		restore_roots:
			os === 'windows'
				? ['C:\\ProgramData\\ResticHub-Restore']
				: os === 'linux'
					? ['/var/lib/restichub-restore']
					: [],
		// The sample installation shows two hosts that talk to the control plane now.
		online:
			(options.status ?? 'active') === 'active' && !options.waiting && ['1', '2'].includes(id),
		last_seen_at: iso(seen),
		first_connected_at: options.waiting ? null : iso(60 * 24 * 30),
		possible_duplicate_of: options.duplicateOf
			? {
					id: options.duplicateOf.id,
					hostname: options.duplicateOf.hostname,
					created_at: iso(
						options.duplicateOf.isOlder ? 60 * 24 * 30 : (options.createdMinutesAgo ?? 0)
					),
					last_seen_at: iso(options.duplicateOf.lastSeenMinutes),
					is_older: options.duplicateOf.isOlder
				}
			: null,
		created_at: iso(options.createdMinutesAgo ?? 60 * 24 * 30),
		certificate_expires_at: iso(-(options.expiresInMinutes ?? 24 * 60 * 20)),
		last_certificate_rotation_at:
			options.rotatedMinutesAgo === undefined || options.rotatedMinutesAgo === null
				? null
				: iso(options.rotatedMinutesAgo),
		superseded_certificate_used_at:
			options.oldCertificateMinutesAgo === undefined ? null : iso(options.oldCertificateMinutesAgo),
		certificate_serial: '0f' + id.padStart(14, '0'),
		protocol_version: options.protocol ?? '1.1',
		control_plane_version: '0.4.2',
		supports_update: true,
		version_status: options.versionStatus ?? 'current',
		revoked_at: options.status === 'revoked' ? iso(60) : null,
		// A Linux host that turned the trust mode on lists its interpreters (FR-HK-08).
		server_scripts:
			os === 'linux' && (options.status ?? 'active') === 'active' && id !== '4'
				? 'enabled'
				: 'disabled',
		script_interpreters:
			os === 'linux' && (options.status ?? 'active') === 'active' && id !== '4'
				? ['bash', 'sh']
				: []
	});
	return [
		agent('1', 'win-fs01', 'windows', 'amd64', '0.4.2', 14, {
			expiresInMinutes: 24 * 27 * 60,
			rotatedMinutesAgo: 3 * 24 * 60,
			duplicateOf: { id: '7', hostname: 'win-fs01-new', isOlder: false, lastSeenMinutes: 5 },
			labels: ['prod', 'files']
		}),
		agent('2', 'srv-db-01', 'linux', 'amd64', '0.4.2', 26, {
			expiresInMinutes: 2 * 24 * 60,
			rotatedMinutesAgo: null,
			// A label with `=` names a `{{agent.label.<key>}}` variable (FR-PF-03).
			labels: ['env=prod', 'role=db']
		}),
		agent('3', 'win-dc01', 'windows', 'amd64', '0.4.1', 60, {
			versionStatus: 'update_available',
			expiresInMinutes: 18 * 24 * 60,
			rotatedMinutesAgo: 12 * 24 * 60,
			oldCertificateMinutesAgo: 90
		}),
		agent('4', 'nas-backup', 'linux', 'arm64', '0.4.2', 120, {
			expiresInMinutes: 22 * 24 * 60,
			rotatedMinutesAgo: 8 * 24 * 60,
			labels: ['storage']
		}),
		agent('5', 'mac-build-01', 'darwin', 'arm64', '0.1.0', 60 * 48, {
			versionStatus: 'unsupported',
			protocol: '0.9',
			expiresInMinutes: 9 * 24 * 60
		}),
		agent('6', 'srv-app-02', 'linux', 'amd64', '0.3.9', 180, {
			status: 'revoked',
			versionStatus: 'update_available',
			expiresInMinutes: 14 * 24 * 60
		}),
		agent('7', 'win-fs01-new', 'windows', 'amd64', '0.4.2', 5, {
			expiresInMinutes: 29 * 24 * 60,
			createdMinutesAgo: 20,
			duplicateOf: { id: '1', hostname: 'win-fs01', isOlder: true, lastSeenMinutes: 14 }
		}),
		agent('8', 'ws-reception', 'windows', 'amd64', '0.4.2', 2, {
			expiresInMinutes: 29 * 24 * 60,
			waiting: true
		})
	];
}

function makeRepositories(): Repository[] {
	if (docsMode()) return docsRepositories();
	if (
		typeof localStorage === 'undefined' ||
		localStorage.getItem(SAMPLE_REPOSITORIES_KEY) !== 'sample'
	) {
		return [];
	}
	const repository = (
		id: string,
		name: string,
		backend: Repository['backend'],
		agent: string | null,
		health: Pick<Repository, 'lock_state' | 'last_check' | 'snapshot_count'>
	): Repository => ({
		id,
		name,
		backend,
		credentials: {
			password: true,
			s3_access_key: backend.kind === 's3',
			s3_secret_key: backend.kind === 's3',
			rest_password: false
		},
		initialized: true,
		maintenance_agent_id: agent,
		created_at: iso(60 * 24 * 40),
		updated_at: iso(60 * 24 * 2),
		created_by: 'u_01',
		shares_location_with: [],
		...health
	});
	return [
		repository(
			'r_1',
			'offsite-s3',
			{ kind: 's3', endpoint: 's3.eu.example.net', bucket: 'restichub-offsite', prefix: 'nas' },
			'4',
			{
				lock_state: 'free',
				last_check: { finished_at: iso(60 * 24 * 2), result: 'passed' },
				snapshot_count: 146
			}
		),
		repository('r_2', 'nas-local', { kind: 'local', path: '/srv/restic/nas' }, '4', {
			lock_state: 'stale',
			last_check: { finished_at: iso(60 * 24 * 6), result: 'passed' },
			snapshot_count: 62
		}),
		...(backendsSample()
			? [
					repository(
						'r_3',
						'rest-main',
						{ kind: 'rest', endpoint: 'https://rest.example.net' },
						'2',
						{
							lock_state: 'free',
							last_check: { finished_at: iso(60 * 24), result: 'passed' },
							snapshot_count: 31
						}
					)
				]
			: [])
	];
}

function makeProfiles(): Profile[] {
	if (docsMode()) return docsProfiles();
	if (
		typeof localStorage === 'undefined' ||
		localStorage.getItem(SAMPLE_PROFILES_KEY) !== 'sample'
	) {
		return [];
	}
	const retention = {
		keep_last: 0,
		keep_hourly: 0,
		keep_daily: 7,
		keep_weekly: 0,
		keep_monthly: 0,
		keep_yearly: 2,
		keep_within: '',
		keep_tags: [],
		group_by: [],
		filter: { hosts: ['web-*'], tags: [], paths: [] }
	};
	return [
		{
			id: 'p_1',
			name: 'web-daily',
			paths: { all: ['/srv'], windows: [], linux: ['/etc'], macos: [] },
			excludes: ['*.tmp', 'node_modules'],
			exclude_files: [],
			tags: ['daily', 'web'],
			options: {
				use_fs_snapshot: false,
				one_file_system: true,
				exclude_caches: true,
				limit_upload_kib: 0,
				limit_download_kib: 0,
				stall_timeout_minutes: 60,
				max_duration_minutes: 2880
			},
			scripts: [],
			parameters: [
				{
					name: 'site_name',
					kind: 'text' as const,
					required: false,
					default_value: 'acme',
					description: 'Site name for the tag',
					hidden: false
				}
			],
			retention,
			check: { read_data_subset: '10%' },
			created_at: iso(60 * 24 * 10),
			updated_at: iso(60),
			created_by: 'u_01'
		},
		{
			id: 'p_2',
			name: 'win-files',
			paths: { all: [], windows: ['C:\\Data'], linux: [], macos: [] },
			excludes: [],
			exclude_files: [],
			tags: ['windows'],
			options: {
				use_fs_snapshot: true,
				one_file_system: false,
				exclude_caches: false,
				limit_upload_kib: 2048,
				limit_download_kib: 0,
				stall_timeout_minutes: 60,
				max_duration_minutes: 2880
			},
			scripts: [],
			parameters: [],
			retention: null,
			check: null,
			created_at: iso(60 * 24 * 5),
			updated_at: iso(60 * 24),
			created_by: 'u_01'
		},
		{
			id: 'p_3',
			name: 'db-nightly',
			paths: { all: ['/var/backups/postgres'], windows: [], linux: ['/etc'], macos: [] },
			excludes: [],
			exclude_files: [],
			tags: ['database'],
			options: {
				use_fs_snapshot: false,
				one_file_system: true,
				exclude_caches: false,
				limit_upload_kib: 0,
				limit_download_kib: 0
			},
			scripts: sampleScripts(),
			parameters: [
				{
					name: 'pg_password',
					kind: 'secret' as const,
					required: true,
					default_value: null,
					description: 'Backup password',
					hidden: false
				},
				{
					name: 'pg_dir',
					kind: 'text' as const,
					required: true,
					default_value: '/var/backups/pg',
					description: 'Directory of the dumps',
					hidden: false
				},
				{
					name: 'keep_logs',
					kind: 'text' as const,
					required: false,
					default_value: '14',
					description: 'Days to keep the dumps',
					hidden: false
				},
				{
					name: 'pg_host',
					kind: 'text' as const,
					required: true,
					default_value: null,
					description: 'Address of the database',
					hidden: false
				}
			],
			retention: null,
			check: null,
			created_at: iso(60 * 24 * 3),
			updated_at: iso(60 * 6),
			created_by: 'u_01'
		}
	]
		.filter((item) => item.id !== 'p_3' || scriptsSample())
		.flatMap((item) =>
			backendsSample() && item.id === 'p_2'
				? [
						item,
						{
							...item,
							id: 'p_4',
							name: 'nas-files',
							paths: { all: ['/srv/files'], windows: [], linux: [], macos: [] }
						}
					]
				: [item]
		);
}

/// The sample scripts of the profile `db-nightly`: a check and a dump before the backup, and a
/// cleanup after it (FR-HK-09).
function sampleScripts(): ScriptDef[] {
	const tail = (
		name: string,
		phase: ScriptDef['phase'],
		body: string,
		policy: ScriptDef['failure_policy']
	) =>
		({
			name,
			interpreter: 'bash',
			phase,
			body,
			timeout_seconds: 600,
			failure_policy: policy,
			env: []
		}) satisfies ScriptDef;
	return [
		{
			...tail(
				'Check free disk space',
				'before',
				'set -euo pipefail\nfree_kb=$(df --output=avail -k "$CHECK_PATH" | tail -n 1 | tr -d \' \')\necho "free: $((free_kb / 1024 / 1024)) GB, needed: $MIN_FREE_GB GB"\n[ "$free_kb" -ge $((MIN_FREE_GB * 1024 * 1024)) ]\n',
				'abort_backup'
			),
			env: [
				{ name: 'CHECK_PATH', kind: 'string', value: '/var/backups' },
				{ name: 'MIN_FREE_GB', kind: 'string', value: '10' }
			],
			template_id: 'builtin:disk-space-check-bash'
		},
		{
			...tail(
				'Dump the PostgreSQL database',
				'before',
				'set -euo pipefail\nmkdir -p "$DUMP_DIR"\ntarget="$DUMP_DIR/$PGDATABASE.dump"\npg_dump --format=custom --file="$target" "$PGDATABASE"\necho "dump written: $target"\n',
				'abort_backup'
			),
			env: [
				{ name: 'PGHOST', kind: 'string', value: 'localhost' },
				{ name: 'PGUSER', kind: 'string', value: 'postgres' },
				{ name: 'PGPASSWORD', kind: 'secret_ref', value: 's_db' },
				{ name: 'PGDATABASE', kind: 'string', value: 'app' },
				// The dump directory is a parameter of the profile, not a text in the script.
				{ name: 'DUMP_DIR', kind: 'parameter', value: 'pg_dir' }
			],
			template_id: 'builtin:postgres-dump-bash'
		},
		{
			...tail(
				'Remove the old dumps',
				'finally',
				'set -euo pipefail\nfind "$DUMP_DIR" -name "*.dump" -mtime +"$KEEP_DAYS" -print -delete\n',
				'continue'
			),
			env: [
				{ name: 'DUMP_DIR', kind: 'string', value: '/var/backups/postgres' },
				{ name: 'KEEP_DAYS', kind: 'string', value: '7' }
			],
			template_id: 'st_1'
		}
	];
}

/// One sample plan that binds the first profile to the first agent (FR-SC-01). A review capture or
/// an e2e test sets the storage key to see it.
function makePlans(): Plan[] {
	if (docsMode()) return docsPlans(nextFireTime);
	if (typeof localStorage === 'undefined' || localStorage.getItem(SAMPLE_PLANS_KEY) !== 'sample') {
		return [];
	}
	const plans: Plan[] = [
		{
			id: 'pl_1',
			name: 'nightly-web',
			profile_id: 'p_1',
			profile_name: 'web-daily',
			repository_id: 'r_1',
			parameter_values: [],
			agent_id: '1',
			agent_hostname: 'win-fs01',
			cron: '0 2 * * *',
			time_zone: 'Europe/Berlin',
			missed_run_policy: 'latest_only',
			enabled: true,
			rpo_seconds: null,
			effective_rpo_seconds: 26 * 3600,
			next_run_at: nextFireTime('0 2 * * *', 'Europe/Berlin'),
			last_fire_time: iso(60 * 24),
			last_success_at: iso(60 * 7),
			rpo_state: 'ok',
			created_at: iso(60 * 24 * 9),
			updated_at: iso(60 * 24)
		},
		{
			id: SCRIPTED_PLAN,
			name: 'nightly-db',
			profile_id: 'p_3',
			profile_name: 'db-nightly',
			repository_id: 'r_1',
			parameter_values: [
				{
					name: 'keep_logs',
					kind: 'text' as const,
					value: '30',
					secret_id: null,
					secret_name: null,
					hidden: false
				}
			],
			agent_id: '2',
			agent_hostname: 'srv-db-01',
			cron: '30 1 * * *',
			time_zone: 'Europe/Berlin',
			missed_run_policy: 'latest_only',
			enabled: true,
			rpo_seconds: null,
			effective_rpo_seconds: 26 * 3600,
			next_run_at: nextFireTime('30 1 * * *', 'Europe/Berlin'),
			last_fire_time: iso(60 * 6),
			last_success_at: iso(60 * 22),
			rpo_state: 'at_risk',
			created_at: iso(60 * 24 * 3),
			updated_at: iso(60 * 6)
		}
	];
	return plans.filter((item) => item.id !== SCRIPTED_PLAN || scriptsSample());
}

/// The sample values of the host srv-db-01: the secrets of the profile db-nightly and one value
/// that no profile declares (FR-PF-10, FR-PF-12).
function makeAgentParameterValues(): Map<string, ParameterValueDef[]> {
	if (docsMode()) {
		return new Map([
			[
				'2',
				[
					{ name: 'pg_dir', kind: 'text', value: '/srv/pgdata' },
					{ name: 'pg_password', kind: 'secret', secret_id: 's_db' }
				] satisfies ParameterValueDef[]
			]
		]);
	}
	if (
		typeof localStorage === 'undefined' ||
		localStorage.getItem(SAMPLE_PROFILES_KEY) !== 'sample' ||
		localStorage.getItem(SAMPLE_PLANS_KEY) !== 'sample' ||
		!scriptsSample()
	) {
		return new Map();
	}
	return new Map([
		[
			'2',
			[
				{ name: 'pg_password', kind: 'secret', secret_id: 's_db' },
				{ name: 'pg_dir', kind: 'text', value: '/var/backups/pg' },
				{ name: 'pg_host', kind: 'text', value: 'db.local' },
				{ name: 'old_dir', kind: 'text', value: '/var/backups/old' }
			] satisfies ParameterValueDef[]
		]
	]);
}

/// Sample jobs of the sample plan, one for each lifecycle state that the Jobs screen shows
/// (FR-SC-09). The sample plan storage key shows them too.
function makeJobs(): MockJob[] {
	if (docsMode()) return docsJobs();
	if (typeof localStorage === 'undefined' || localStorage.getItem(SAMPLE_PLANS_KEY) !== 'sample') {
		return [];
	}
	const job = (
		id: string,
		status: JobStatus,
		resultCode: Job['result_code'],
		message: string | null,
		createdMinutesAgo: number,
		startedMinutesAgo: number | null,
		finishedMinutesAgo: number | null
	): MockJob => ({
		job: {
			id,
			kind: 'backup',
			repository_id: 'r_1',
			repository_name: 'primary-s3',
			agent_id: '1',
			agent_hostname: 'win-fs01',
			plan_id: 'pl_1',
			plan_name: 'nightly-web',
			status,
			result_code: resultCode,
			result_message: message,
			created_at: iso(createdMinutesAgo),
			updated_at: iso(finishedMinutesAgo ?? startedMinutesAgo ?? createdMinutesAgo),
			finished_at: finishedMinutesAgo === null ? null : iso(finishedMinutesAgo),
			started_at: startedMinutesAgo === null ? null : iso(startedMinutesAgo),
			expires_at: null,
			run_at: iso(createdMinutesAgo),
			attempt: 0
		},
		// A sample job never changes on its own.
		readyAt: Number.MAX_SAFE_INTEGER,
		repositoryId: 'r_1',
		initializes: false
	});
	const scripted = job('j_s7', 'succeeded', 'succeeded', null, 60 * 5 + 6, 60 * 5 + 5, 60 * 5);
	scripted.job.plan_id = SCRIPTED_PLAN;
	scripted.job.plan_name = 'nightly-db';
	scripted.job.agent_id = '2';
	scripted.job.agent_hostname = 'srv-db-01';
	return [
		...(scriptsSample() ? [scripted] : []),
		job('j_s1', 'running', null, null, 12, 11, null),
		job('j_s2', 'queued', null, null, 3, null, null),
		job('j_s3', 'succeeded', 'succeeded', null, 60 * 24 + 40, 60 * 24 + 38, 60 * 24 + 20),
		job('j_s6', 'succeeded', 'succeeded_with_warnings', null, 60 * 30, 60 * 30 - 2, 60 * 30 - 20),
		job('j_s8', 'failed', 'failed', 'interrupted', 60 * 8 + 5, 60 * 8 + 4, 60 * 8),
		job('j_s4', 'failed', 'config_error', 'compile_failed', 60 * 48 + 5, null, 60 * 48 + 5),
		job(
			'j_s5',
			'dead_letter',
			'failed',
			'lock_retries_exhausted',
			60 * 72 + 30,
			60 * 72,
			60 * 72 - 20
		)
	];
}

function makeUsers(): User[] {
	return [
		{
			id: 'u_01',
			username: 'admin',
			display_name: 'Anna Petrova',
			role: 'admin',
			disabled: false,
			shared: false,
			platform_admin: true,
			last_sign_in_at: iso(60 * 2)
		},
		{
			id: 'u_02',
			username: 'operator',
			display_name: 'Boris Ivanov',
			role: 'operator',
			disabled: false,
			shared: false,
			platform_admin: false,
			last_sign_in_at: iso(60 * 24)
		},
		{
			id: 'u_03',
			username: 'viewer',
			display_name: 'Vera Sokolova',
			role: 'viewer',
			disabled: true,
			shared: true,
			platform_admin: false,
			last_sign_in_at: iso(60 * 24 * 90)
		}
	];
}

/** The memberships of the caller (ADR-0025). */
function makeMemberships(): TenantAccess[] {
	if (docsMode()) return docsMemberships();
	return [
		{ id: 't_01', name: 'acme', role: 'admin' },
		{ id: 't_02', name: 'globex', role: 'operator' },
		{ id: 't_03', name: 'initech', role: 'viewer' },
		{ id: 't_04', name: 'northwind', role: 'admin' },
		{ id: 't_05', name: 'umbrella', role: 'viewer' },
		{ id: 't_06', name: 'brightline', role: 'operator' },
		{ id: 't_07', name: 'redwood', role: 'admin' },
		{ id: 't_08', name: 'summit', role: 'viewer' }
	];
}

function makeTenants(): Tenant[] {
	if (docsMode()) return docsTenants();
	return [
		{
			id: 't_01',
			name: 'acme',
			status: 'active',
			created_at: iso(60 * 24 * 90),
			user_count: 4,
			agent_count: 24,
			admin_state: 'present'
		},
		{
			id: 't_02',
			name: 'globex',
			status: 'active',
			created_at: iso(60 * 24 * 60),
			user_count: 2,
			agent_count: 3,
			admin_state: 'present'
		},
		{
			id: 't_03',
			name: 'initech',
			status: 'suspended',
			created_at: iso(60 * 24 * 30),
			user_count: 0,
			agent_count: 11,
			admin_state: 'none'
		}
	];
}

/** The installation accounts with their memberships (ADR-0028). */
function makePlatformUsers(): PlatformUser[] {
	return [
		{
			id: 'pu_01',
			username: 'root',
			display_name: 'Platform Admin',
			email: null,
			email_verified: false,
			disabled: false,
			platform_admin: true,
			memberships: [{ tenant_id: 't_01', tenant_name: 'acme', role: 'admin', disabled: false }]
		},
		{
			// The account of the mock session (`me`), so the record page shows its own account.
			id: 'u_01',
			username: 'admin',
			display_name: 'Anna Petrova',
			email: 'anna@example.com',
			email_verified: false,
			disabled: false,
			platform_admin: true,
			memberships: [
				{ tenant_id: 't_01', tenant_name: 'acme', role: 'admin', disabled: false },
				{ tenant_id: 't_02', tenant_name: 'globex', role: 'viewer', disabled: false }
			]
		},
		{
			id: 'pu_03',
			username: 'boris',
			display_name: 'Boris Ivanov',
			email: null,
			email_verified: false,
			disabled: true,
			platform_admin: false,
			memberships: []
		}
	];
}

function makeTokens(): ApiToken[] {
	return [
		{
			id: 'k_01',
			name: 'ansible',
			role: 'admin',
			display_prefix: 'ab12cd34',
			created_at: iso(60 * 24 * 15),
			expires_at: null,
			last_used_at: iso(120),
			revoked_at: null
		},
		{
			id: 'k_02',
			name: 'monitoring',
			role: 'viewer',
			display_prefix: 'ef56gh78',
			created_at: iso(60 * 24 * 7),
			expires_at: iso(-60 * 24 * 90),
			last_used_at: null,
			revoked_at: null
		}
	];
}

function makeAudit(): AuditRecord[] {
	if (docsMode()) return docsAudit();
	return [
		{
			id: 'a_01',
			tenant_id: 't_01',
			occurred_at: iso(3),
			actor_type: 'user',
			actor_id: 'u_01',
			source_ip: '10.0.0.5',
			action: 'user_update',
			object_type: 'user',
			object_id: 'u_03',
			object_name: 'Vera Sokolova',
			actor_name: 'Anna Petrova',
			diff: { disabled: { old: false, new: true } }
		},
		{
			id: 'a_02',
			tenant_id: 't_01',
			occurred_at: iso(40),
			actor_type: 'user',
			actor_id: 'u_01',
			source_ip: '10.0.0.5',
			action: 'api_token_create',
			object_type: 'api_token',
			object_id: 'k_02',
			object_name: 'monitoring',
			actor_name: 'Anna Petrova',
			diff: {
				old: null,
				new: { name: 'monitoring', role: 'viewer', display_prefix: 'ef56gh78' }
			}
		},
		{
			id: 'a_03',
			tenant_id: 't_01',
			occurred_at: iso(60 * 5),
			actor_type: 'api_token',
			actor_id: 'k_01',
			source_ip: '10.0.0.9',
			action: 'tenant_suspend',
			object_type: 'tenant',
			object_id: 't_03',
			object_name: 'initech',
			actor_name: 'ci-deploy',
			diff: { status: { old: 'active', new: 'suspended' } }
		},
		{
			id: 'a_04',
			tenant_id: 't_01',
			occurred_at: iso(60 * 24),
			actor_type: 'user',
			actor_id: 'u_01',
			source_ip: '10.0.0.5',
			action: 'user_create',
			object_type: 'user',
			object_id: 'u_02',
			object_name: 'Boris Ivanov',
			actor_name: 'Anna Petrova',
			diff: {
				old: null,
				new: { username: 'operator', display_name: 'Boris Ivanov', role: 'operator' }
			}
		},
		{
			id: 'a_05',
			tenant_id: 't_01',
			occurred_at: iso(60 * 24 * 2),
			actor_type: 'system',
			actor_id: null,
			source_ip: '127.0.0.1',
			action: 'sign_in',
			object_type: 'user',
			object_id: 'u_01',
			object_name: 'Anna Petrova',
			actor_name: null,
			diff: null
		},
		{
			id: 'a_06',
			tenant_id: 't_01',
			occurred_at: iso(60 * 24 * 3),
			actor_type: 'user',
			actor_id: 'u_01',
			source_ip: '10.0.0.5',
			action: 'user_update',
			object_type: 'user',
			object_id: 'u_01',
			object_name: 'Anna Petrova',
			actor_name: 'Anna Petrova',
			diff: { password: { old: REDACTED, new: REDACTED } }
		},
		// A longer history, so the log shows more than one page.
		...Array.from({ length: 140 }, (_, index): AuditRecord => ({
			id: `a_run_${String(index).padStart(3, '0')}`,
			tenant_id: 't_01',
			occurred_at: iso(60 * 24 * 3 + 30 * (index + 1)),
			actor_type: 'system',
			actor_id: null,
			source_ip: null,
			action: 'job_run',
			object_type: 'job',
			object_id: `j_${String(index).padStart(3, '0')}`,
			object_name: index % 2 === 0 ? 'nightly-web' : 'nightly-db',
			actor_name: null,
			diff: null
		}))
	];
}

/** A mock job with the time when it finishes, so the polling dialog shows progress then a result. */
interface MockJob {
	job: Job;
	readyAt: number;
	repositoryId: string;
	initializes: boolean;
}

function isTerminal(status: JobStatus): boolean {
	return (
		status === 'succeeded' ||
		status === 'failed' ||
		status === 'expired' ||
		status === 'dead_letter'
	);
}

function notFound(): ApiError {
	return new ApiError({ status: 404, code: 'not_found', title: 'Not Found' });
}

function blockedError(usage: UsageView): ApiError {
	return new ApiError({
		status: 409,
		code: usage.blocked_by ?? 'conflict',
		title: 'Conflict',
		blockers: usage.blockers
	});
}

export class MockApiService {
	private users: User[] = makeUsers();
	private tenants: Tenant[] = makeTenants();
	private platformUsers: PlatformUser[] = makePlatformUsers();
	private tokens: ApiToken[] = makeTokens();
	private agents: Agent[] = makeAgents();
	private enrollmentTokens: EnrollmentToken[] = [];
	private hostInstallation: HostInstallation = { restic_source: 'github' };
	private repositories: Repository[] = makeRepositories();
	private jobs: MockJob[] = makeJobs();
	private maintenance = new Map<
		string,
		{
			time_zone: string;
			retention: { cron: string; enabled: boolean };
			check: { cron: string; enabled: boolean };
		}
	>();
	private profiles: Profile[] = makeProfiles();
	private plans: Plan[] = makePlans();
	private agentParameters: Map<string, ParameterValueDef[]> = makeAgentParameterValues();
	private alertMock = new MockAlerts();
	private scriptMock = new MockScripts();
	private audit: AuditRecord[] = makeAudit();
	private memberships: TenantAccess[] = makeMemberships();
	private currentTenant = 't_01';
	// The mock stands for a ready instance, so the setup screen stays reachable at its own route.
	// A fresh page starts without a session, the way the real installation does. With the session
	// key or the docs key set the sign-in state survives a page load, so a direct visit keeps the
	// session.
	private setupDone = !docsSetupMode();
	private signedIn =
		(platformAdminNoOrg() || docsMode()) &&
		typeof sessionStorage !== 'undefined' &&
		sessionStorage.getItem(SESSION_SIGNED_IN_KEY) === '1';

	private me(): Me {
		if (platformAdminNoOrg()) {
			// A Platform Admin without a membership: no current organization (ADR-0029).
			return { user: this.users[0], tenant: null, role: this.users[0].role, platform_admin: true };
		}
		const tenant = this.memberships.find((item) => item.id === this.currentTenant);
		return {
			user: this.users[0],
			tenant: tenant
				? { id: tenant.id, name: tenant.name }
				: { id: this.tenants[0].id, name: this.tenants[0].name },
			role: tenant?.role ?? this.users[0].role,
			// The mock stands for a Platform Admin, so the platform screens appear (ADR-0029).
			platform_admin: true
		};
	}

	async listMemberships(): Promise<TenantAccess[]> {
		if (platformAdminNoOrg()) return [];
		return [...this.memberships];
	}

	async switchTenant(tenantId: string): Promise<Me> {
		const tenant = this.memberships.find((item) => item.id === tenantId);
		if (!tenant) throw new Error('not found');
		this.currentTenant = tenantId;
		return this.me();
	}

	async signIn(_request: SignInRequest): Promise<Me> {
		void _request;
		this.signedIn = true;
		if ((platformAdminNoOrg() || docsMode()) && typeof sessionStorage !== 'undefined') {
			sessionStorage.setItem(SESSION_SIGNED_IN_KEY, '1');
		}
		return this.me();
	}

	async signOut(): Promise<void> {
		this.signedIn = false;
		if (typeof sessionStorage !== 'undefined') sessionStorage.removeItem(SESSION_SIGNED_IN_KEY);
		return undefined;
	}

	async currentUser(): Promise<Me> {
		// An anonymous caller gets a 401 from the control plane, and the session store
		// reads that as no session.
		if (!this.signedIn) throw new Error('no session');
		return this.me();
	}

	async changePassword(request: ChangePasswordRequest): Promise<void> {
		// The e2e tests sign in with this password; the mock sign-in accepts any password.
		if (request.current_password !== 'secret') {
			throw new ApiError({
				status: 400,
				code: 'invalid_argument',
				title: 'Bad Request',
				field: 'current_password',
				reason: 'invalid_credentials'
			});
		}
	}

	async setupStatus(): Promise<SetupStatus> {
		return { setup_required: !this.setupDone, tenancy_mode: 'multi' };
	}

	async instance(): Promise<Instance> {
		return { tenancy_mode: 'multi', setup_required: !this.setupDone };
	}

	async about(): Promise<About> {
		return {
			version: '0.1.0-rc.1',
			prerelease: true,
			revision: 'dev',
			protocol: { major: 1, minor: 1 },
			agent_protocol: { major: 1, minimum_minor: 0 },
			schema_level: 60,
			environment: {
				os: 'linux',
				os_version: 'Ubuntu 24.04.1 LTS',
				kernel: '6.8.0-45-generic',
				arch: 'x86_64',
				container: true,
				database: '16.4'
			}
		};
	}

	async setup(_request: SetupRequest): Promise<Me> {
		void _request;
		this.setupDone = true;
		return this.me();
	}

	async listUsers(): Promise<User[]> {
		return [...this.users];
	}

	async getUser(id: string): Promise<User> {
		const user = this.users.find((item) => item.id === id);
		if (!user) throw new ApiError({ status: 404, code: 'not_found', title: 'Not Found' });
		return { ...user };
	}

	async createUser(request: CreateUserRequest): Promise<User> {
		const user: User = {
			id: `u_${this.users.length + 1}`,
			username: request.username,
			display_name: request.display_name,
			role: request.role as User['role'],
			disabled: false,
			shared: false,
			platform_admin: false
		};
		this.users = [...this.users, user];
		return user;
	}

	async updateUser(id: string, patch: UpdateUserRequest): Promise<User> {
		const index = this.users.findIndex((user) => user.id === id);
		if (index === -1) throw new Error('not found');
		const current = this.users[index];
		const updated: User = {
			...current,
			display_name: patch.display_name ?? current.display_name,
			disabled: patch.disabled ?? current.disabled,
			role: (patch.role as User['role'] | undefined) ?? current.role
		};
		this.users = this.users.map((user) => (user.id === id ? updated : user));
		return updated;
	}

	async deleteUser(id: string): Promise<void> {
		this.users = this.users.map((user) => (user.id === id ? { ...user, disabled: true } : user));
	}

	async resetUserPassword(_id: string, _request: ResetPasswordRequest): Promise<void> {
		void _id;
		void _request;
		return undefined;
	}

	async listTokens(): Promise<ApiToken[]> {
		return [...this.tokens];
	}

	async createToken(request: CreateApiTokenRequest): Promise<ApiTokenCreated> {
		const created: ApiTokenCreated = {
			id: `k_${this.tokens.length + 1}`,
			name: request.name,
			role: request.role as ApiTokenCreated['role'],
			display_prefix: 'ef56gh78',
			expires_at: request.expires_at ?? null,
			token: 'rh_EXAMPLEONLYVALUE0000000000000000000000000000'
		};
		const token: ApiToken = {
			id: created.id,
			name: created.name,
			role: created.role,
			display_prefix: created.display_prefix,
			created_at: new Date().toISOString(),
			expires_at: created.expires_at ?? null,
			last_used_at: null,
			revoked_at: null
		};
		this.tokens = [...this.tokens, token];
		return created;
	}

	async revokeToken(id: string): Promise<void> {
		this.tokens = this.tokens.map((token) =>
			token.id === id ? { ...token, revoked_at: new Date().toISOString() } : token
		);
	}

	async listAgents(): Promise<Agent[]> {
		return [...this.agents];
	}

	async searchAgents(query: AgentQuery): Promise<AgentListResponse> {
		const list = (value?: string) =>
			(value ?? '')
				.split(',')
				.map((item) => item.trim())
				.filter(Boolean);
		const stateOf = (agent: Agent): HostState => {
			if (agent.status === 'revoked') return 'revoked';
			if (!agent.first_connected_at) return 'waiting';
			return agent.online ? 'online' : 'offline';
		};
		const needle = (query.q ?? '').trim().toLowerCase();
		const states = list(query.state);
		const systems = list(query.os);
		const versions = list(query.agent_version);
		const labels = list(query.label);
		const others = (agent: Agent) =>
			(!needle ||
				agent.hostname.toLowerCase().includes(needle) ||
				agent.labels.some((label) => label.toLowerCase().includes(needle))) &&
			(systems.length === 0 || systems.includes(agent.os)) &&
			(versions.length === 0 || versions.includes(agent.agent_version)) &&
			(labels.length === 0 || agent.labels.some((label) => labels.includes(label))) &&
			(!query.server_scripts ||
				(agent.server_scripts === 'enabled') === (query.server_scripts === 'enabled'));
		const matching = this.agents.filter(
			(agent) => others(agent) && (states.length === 0 || states.includes(stateOf(agent)))
		);
		const key = query.sort ?? 'created_at';
		const factor = (query.order ?? 'desc') === 'desc' ? -1 : 1;
		const value = (agent: Agent): string =>
			key === 'hostname'
				? agent.hostname.toLowerCase()
				: key === 'last_seen_at'
					? (agent.last_seen_at ?? '')
					: key === 'agent_version'
						? agent.agent_version
						: key === 'os'
							? agent.os
							: agent.created_at;
		const sorted = [...matching].sort((a, b) => factor * value(a).localeCompare(value(b)));
		const offset = query.offset ?? 0;
		const limit = query.limit ?? 50;
		const visible = this.agents.filter(
			(agent) => states.length === 0 || states.includes('revoked') || agent.status !== 'revoked'
		);
		const count = (pick: (agent: Agent) => string[]) => {
			const counts = new Map<string, number>();
			for (const agent of visible) {
				for (const item of pick(agent)) counts.set(item, (counts.get(item) ?? 0) + 1);
			}
			return [...counts].map(([item, total]) => ({ value: item, count: total }));
		};
		const base = this.agents.filter(others);
		return {
			items: sorted.slice(offset, offset + limit).map((agent) => ({ ...agent })),
			next_cursor: null,
			total: matching.length,
			total_capped: false,
			facets: query.facets
				? {
						states: {
							online: base.filter((agent) => stateOf(agent) === 'online').length,
							offline: base.filter((agent) => stateOf(agent) === 'offline').length,
							waiting: base.filter((agent) => stateOf(agent) === 'waiting').length,
							revoked: base.filter((agent) => stateOf(agent) === 'revoked').length
						},
						os: count((agent) => [agent.os]),
						agent_versions: count((agent) => [agent.agent_version]),
						labels: count((agent) => agent.labels)
					}
				: null
		};
	}

	async getAgent(id: string): Promise<Agent> {
		const agent = this.agents.find((item) => item.id === id);
		if (!agent) throw new Error('not found');
		return { ...agent };
	}

	async getAgentParameters(id: string): Promise<HostParameters> {
		if (!this.agents.some((item) => item.id === id)) throw notFound();
		return { agent_id: id, parameters: this.parameterTable(id) };
	}

	async replaceAgentParameters(
		id: string,
		parameters: ParameterValueDef[]
	): Promise<HostParameters> {
		if (!this.agents.some((item) => item.id === id)) throw notFound();
		const before = this.agentParameters.get(id) ?? [];
		const secrets = (values: ParameterValueDef[]) =>
			values
				.filter((value) => value.kind === 'secret')
				.map((value) => `${value.name}:${value.secret_id ?? ''}`)
				.sort()
				.join(',');
		// Only an Admin changes a secret value (ADR-0047).
		if (secrets(before) !== secrets(parameters) && this.me().role !== 'admin') {
			throw new ApiError({ status: 403, code: 'forbidden', title: 'Forbidden' });
		}
		this.agentParameters.set(
			id,
			parameters.map((value) => ({ ...value }))
		);
		const broken = this.plans
			.filter((plan) => plan.agent_id === id)
			.filter((plan) => this.missingValues(plan).length > 0);
		if (broken.length > 0) {
			const names = [...new Set(broken.flatMap((plan) => this.missingValues(plan)))];
			throw this.plansRefusal(broken, names);
		}
		return { agent_id: id, parameters: this.parameterTable(id) };
	}

	/// The rows of the parameter table of a host (FR-PF-10, FR-PF-12).
	private parameterTable(id: string): HostParameterRow[] {
		const mayReadText = this.me().role !== 'viewer';
		const stored = this.agentParameters.get(id) ?? [];
		const declared = this.declaredOfHost(id);
		const names = [
			...declared.map((item) => item.definition.name),
			...stored
				.map((value) => value.name)
				.filter((name) => !declared.some((d) => d.definition.name === name))
		];
		return names.map((name) => {
			const found = declared.find((item) => item.definition.name === name);
			const value = stored.find((item) => item.name === name);
			const kind = found?.definition.kind ?? value?.kind ?? 'text';
			const secret = value?.secret_id
				? (this.scriptMock.listSecrets().find((item) => item.id === value.secret_id)?.name ?? null)
				: null;
			const hidden = mayReadText ? false : kind === 'text' && Boolean(value);
			return {
				name,
				kind,
				required: found?.definition.required ?? false,
				default_value: found?.definition.default_value ?? null,
				description: found?.definition.description ?? null,
				needed_by: found ? [...found.needed_by] : [],
				value: value
					? {
							kind,
							value: kind === 'text' && mayReadText ? (value.value ?? '') : null,
							secret_id: value.secret_id ?? null,
							secret_name: secret
						}
					: null,
				unused: !found,
				hidden
			} satisfies HostParameterRow;
		});
	}

	/// The parameters that the profiles of the plans of a host declare, with the profiles.
	private declaredOfHost(id: string): {
		definition: Profile['parameters'][number];
		needed_by: string[];
	}[] {
		const result: { definition: Profile['parameters'][number]; needed_by: string[] }[] = [];
		for (const plan of this.plans.filter((item) => item.agent_id === id)) {
			const profile = this.profiles.find((item) => item.id === plan.profile_id);
			for (const definition of profile?.parameters ?? []) {
				const known = result.find((item) => item.definition.name === definition.name);
				if (known) {
					if (!known.needed_by.includes(profile!.name)) known.needed_by.push(profile!.name);
					known.definition.required = known.definition.required || definition.required;
				} else {
					result.push({ definition: { ...definition }, needed_by: [profile!.name] });
				}
			}
		}
		return result;
	}

	/// The declarations that a plan would save without a value (FR-PF-11).
	private missingValues(plan: Plan, profile?: Profile): string[] {
		const declared = profile ?? this.profiles.find((item) => item.id === plan.profile_id);
		const stored = this.agentParameters.get(plan.agent_id) ?? [];
		return (declared?.parameters ?? [])
			.filter((definition) => definition.required)
			.filter(
				(definition) =>
					!plan.parameter_values.some(
						(value) => value.name === definition.name && value.kind === definition.kind
					) &&
					!stored.some(
						(value) => value.name === definition.name && value.kind === definition.kind
					) &&
					!(definition.kind === 'text' && definition.default_value)
			)
			.map((definition) => definition.name);
	}

	/// The values of a plan request as a reader sees them (FR-PF-10).
	private planValues(values: ParameterValueDef[]): Plan['parameter_values'] {
		return values.map((value) => ({
			name: value.name,
			kind: value.kind,
			value: value.kind === 'text' ? (value.value ?? '') : null,
			secret_id: value.secret_id ?? null,
			secret_name: value.secret_id
				? (this.scriptMock.listSecrets().find((item) => item.id === value.secret_id)?.name ?? null)
				: null,
			hidden: false
		}));
	}

	/// A plan save without a value for a required parameter is refused (FR-PF-11).
	private refuseMissingValues(plan: Plan, profile: Profile): void {
		const missing = this.missingValues(plan, profile);
		if (missing.length === 0) return;
		throw new ApiError({
			status: 400,
			code: 'invalid_argument',
			title: 'Bad Request',
			field: 'parameter_values',
			reason: 'parameter_missing',
			parameters: missing
		});
	}

	/// The refusal that names the plans without a required value (FR-PF-11).
	private plansRefusal(plans: Plan[], names: string[] = []): ApiError {
		return new ApiError({
			status: 400,
			code: 'invalid_argument',
			title: 'Bad Request',
			field: 'parameters',
			reason: 'parameter_missing_in_plans',
			parameters: names,
			blockers: {
				items: plans.map((plan) => ({ kind: 'plan', id: plan.id, name: plan.name })),
				total: plans.length
			}
		});
	}

	async editAgent(id: string, changes: EditAgentRequest): Promise<Agent> {
		const agent = this.agents.find((item) => item.id === id);
		if (!agent) throw new Error('not found');
		if (changes.hostname != null) agent.hostname = changes.hostname;
		if (changes.labels != null) agent.labels = [...new Set(changes.labels)];
		return agent;
	}

	async updateAgent(id: string, version: string): Promise<void> {
		const agent = this.agents.find((item) => item.id === id);
		if (!agent || version !== agent.control_plane_version) throw new Error('conflict');
		agent.update_status = 'installed';
		agent.agent_version = version;
		agent.version_status = 'current';
	}

	async revokeAgent(id: string): Promise<void> {
		this.agents = this.agents.map((agent) =>
			agent.id === id
				? { ...agent, status: 'revoked', revoked_at: new Date().toISOString() }
				: agent
		);
	}

	async reenrollAgent(id: string): Promise<EnrollmentTokenCreated> {
		const agent = this.agents.find((item) => item.id === id);
		if (!agent || agent.status === 'revoked') throw new Error('conflict');
		const created = await this.createEnrollmentToken({ labels: [] });
		this.enrollmentTokens = this.enrollmentTokens.map((token) =>
			token.id === created.id ? { ...token, replaces_agent_id: id } : token
		);
		return created;
	}

	async replaceAgent(id: string, oldAgentId: string): Promise<ReplaceAgentResponse> {
		const agent = this.agents.find((item) => item.id === id);
		if (
			!agent ||
			agent.possible_duplicate_of?.id !== oldAgentId ||
			!agent.possible_duplicate_of.is_older
		)
			throw new Error('not found');
		this.agents = this.agents.map((item) => {
			if (item.id === oldAgentId) {
				return {
					...item,
					status: 'revoked',
					possible_duplicate_of: null,
					revoked_at: new Date().toISOString()
				};
			}
			return item.id === id ? { ...item, possible_duplicate_of: null } : item;
		});
		return { plans_moved: 0, repositories_moved: 0, queued_jobs_moved: 0 };
	}

	async listEnrollmentTokens(query: EnrollmentTokenQuery = {}): Promise<EnrollmentToken[]> {
		if (!query.pending) return [...this.enrollmentTokens];
		const now = Date.now();
		return this.enrollmentTokens.filter(
			(token) => !token.used_at && !token.revoked_at && new Date(token.expires_at).getTime() > now
		);
	}

	async getEnrollmentToken(id: string): Promise<EnrollmentToken> {
		const token = this.enrollmentTokens.find((item) => item.id === id);
		if (!token) throw new Error('not found');
		return { ...token };
	}

	async createEnrollmentToken(
		request: CreateEnrollmentTokenRequest
	): Promise<EnrollmentTokenCreated> {
		const now = new Date();
		// ADR-0032: the default time to live is one hour.
		const ttl = request.ttl_seconds ?? 3600;
		const value = 're_EXAMPLEONLYVALUE00000000000000000000000000';
		const prefix = value.slice(3, 11);
		const created: EnrollmentTokenCreated = {
			id: `e_${this.enrollmentTokens.length + 1}`,
			token: value,
			display_prefix: prefix,
			labels: request.labels ?? [],
			expires_at: new Date(now.getTime() + ttl * 1000).toISOString(),
			created_at: now.toISOString()
		};
		const token: EnrollmentToken = {
			id: created.id,
			display_prefix: prefix,
			labels: created.labels,
			expires_at: created.expires_at,
			used_at: null,
			revoked_at: null,
			revoked_by_user_id: null,
			created_at: created.created_at,
			created_by: this.users[0].id,
			replaces_agent_id: null,
			used_by_agent_id: null
		};
		this.enrollmentTokens = [...this.enrollmentTokens, token];
		// A screenshot run sets this key to show the dialog after a host used the token.
		if (typeof localStorage !== 'undefined' && localStorage.getItem(ENROLL_SOON_KEY) === 'soon') {
			setTimeout(() => {
				this.enrollmentTokens = this.enrollmentTokens.map((item) =>
					item.id === token.id
						? { ...item, used_at: new Date().toISOString(), used_by_agent_id: '8' }
						: item
				);
			}, 1500);
		}
		return created;
	}

	async revokeEnrollmentToken(id: string): Promise<void> {
		const token = this.enrollmentTokens.find((item) => item.id === id);
		if (!token) throw new Error('not found');
		const refusal = token.used_at
			? 'token_used'
			: token.revoked_at
				? 'token_already_revoked'
				: new Date(token.expires_at).getTime() <= Date.now()
					? 'token_expired'
					: null;
		if (refusal) {
			throw new ApiError({ status: 409, code: refusal, title: 'Conflict' });
		}
		token.revoked_at = new Date().toISOString();
		token.revoked_by_user_id = this.users[0].id;
	}

	async listRepositories(): Promise<Repository[]> {
		return [...this.repositories];
	}

	async createRepository(request: CreateRepositoryRequest): Promise<Repository> {
		const now = new Date().toISOString();
		const repository: Repository = {
			id: `r_${this.repositories.length + 1}`,
			name: request.name,
			backend: request.backend,
			credentials: {
				password: true,
				s3_access_key: request.backend.kind === 's3',
				s3_secret_key: request.backend.kind === 's3',
				rest_password: request.backend.kind === 'rest' && !!request.rest_password
			},
			initialized: false,
			maintenance_agent_id: request.maintenance_agent_id ?? null,
			created_at: now,
			updated_at: now,
			created_by: this.users[0].id,
			lock_state: 'free',
			shares_location_with: []
		};
		this.repositories = [...this.repositories, repository];
		return repository;
	}

	async updateRepository(id: string, request: UpdateRepositoryRequest): Promise<Repository> {
		const current = this.repositories.find((item) => item.id === id);
		if (!current) throw new Error('not found');
		const kind = request.backend?.kind ?? current.backend.kind;
		const updated: Repository = {
			...current,
			name: request.name ?? current.name,
			backend: request.backend ?? current.backend,
			credentials: {
				password: true,
				s3_access_key: kind === 's3' ? true : current.credentials.s3_access_key,
				s3_secret_key: kind === 's3' ? true : current.credentials.s3_secret_key,
				rest_password: !!request.rest_password || current.credentials.rest_password
			},
			maintenance_agent_id:
				request.maintenance_agent_id === undefined
					? current.maintenance_agent_id
					: request.maintenance_agent_id || null,
			updated_at: new Date().toISOString()
		};
		this.repositories = this.repositories.map((item) => (item.id === id ? updated : item));
		return updated;
	}

	async repositoryUsage(id: string): Promise<UsageView> {
		if (!this.repositories.some((item) => item.id === id)) throw notFound();
		const plans = this.plans.filter((item) => item.repository_id === id);
		if (plans.length === 0) return { blocked_by: null, blockers: { items: [], total: 0 } };
		return {
			blocked_by: 'repository_in_use',
			blockers: {
				items: plans.slice(0, 10).map((item) => ({ kind: 'plan', id: item.id, name: item.name })),
				total: plans.length
			}
		};
	}

	async deleteRepository(id: string): Promise<void> {
		const usage = await this.repositoryUsage(id);
		if (usage.blocked_by) throw blockedError(usage);
		this.repositories = this.repositories.filter((item) => item.id !== id);
	}

	async initRepository(id: string, request?: JobActionRequest): Promise<Job> {
		return this.startJob(id, 'init', request);
	}

	async testAccessRepository(id: string, request?: JobActionRequest): Promise<Job> {
		return this.startJob(id, 'test_access', request);
	}

	async getMaintenance(id: string): Promise<Maintenance> {
		const repository = this.repositories.find((item) => item.id === id);
		if (!repository) throw new Error('not found');
		return this.maintenanceView(repository);
	}

	async updateMaintenance(id: string, request: UpdateMaintenanceRequest): Promise<Maintenance> {
		const repository = this.repositories.find((item) => item.id === id);
		if (!repository) throw new Error('not found');
		for (const [field, cron] of [
			['retention.cron', request.retention.cron],
			['check.cron', request.check.cron]
		]) {
			if (cron.trim().split(/\s+/).length !== 5) {
				throw problemError('invalid_argument', field, 'invalid_format');
			}
		}
		this.maintenance.set(id, {
			time_zone: request.time_zone,
			retention: { ...request.retention },
			check: { ...request.check }
		});
		return this.maintenanceView(repository);
	}

	async runMaintenance(id: string, task: MaintenanceTask): Promise<Job> {
		const repository = this.repositories.find((item) => item.id === id);
		if (!repository) throw new Error('not found');
		if (!repository.maintenance_agent_id) {
			throw problemError('invalid_argument', 'maintenance_agent_id', 'empty');
		}
		if (!repository.initialized) throw problemError('conflict', 'id', 'conflict');
		const now = new Date().toISOString();
		const agentId = repository.maintenance_agent_id;
		const job: Job = {
			id: `j_${this.jobs.length + 1}`,
			kind: task === 'retention' ? 'forget' : 'check',
			repository_id: id,
			agent_id: agentId,
			status: 'queued',
			result_code: null,
			result_message: null,
			created_at: now,
			updated_at: now,
			finished_at: null,
			expires_at: null,
			plan_id: null,
			plan_name: null,
			agent_hostname: this.agents.find((item) => item.id === agentId)?.hostname ?? null,
			repository_name: repository.name,
			started_at: null,
			run_at: now,
			attempt: 0
		};
		this.jobs = [
			...this.jobs,
			{ job, readyAt: Date.now() + 700, repositoryId: id, initializes: false }
		];
		return { ...job };
	}

	async unlockAllRepository(id: string, confirm: string): Promise<Job> {
		const repository = this.repositories.find((item) => item.id === id);
		if (!repository) throw new Error('not found');
		if (confirm !== repository.name) throw problemError('invalid_argument', 'confirm', 'mismatch');
		if (!repository.maintenance_agent_id) {
			throw problemError('invalid_argument', 'maintenance_agent_id', 'empty');
		}
		const now = new Date().toISOString();
		const agentId = repository.maintenance_agent_id;
		const job: Job = {
			id: `j_${this.jobs.length + 1}`,
			kind: 'unlock_all',
			repository_id: id,
			agent_id: agentId,
			status: 'queued',
			result_code: null,
			result_message: null,
			created_at: now,
			updated_at: now,
			finished_at: null,
			expires_at: null,
			plan_id: null,
			plan_name: null,
			agent_hostname: this.agents.find((item) => item.id === agentId)?.hostname ?? null,
			repository_name: repository.name,
			started_at: null,
			run_at: now,
			attempt: 0
		};
		this.jobs = [
			...this.jobs,
			{ job, readyAt: Date.now() + 700, repositoryId: id, initializes: false }
		];
		return { ...job };
	}

	private maintenanceView(repository: Repository): Maintenance {
		const stored = this.maintenance.get(repository.id) ?? {
			time_zone: 'UTC',
			retention: { cron: '0 3 * * 0', enabled: true },
			check: { cron: '0 4 1 * *', enabled: true }
		};
		const schedule = (input: { cron: string; enabled: boolean }) => ({
			cron: input.cron,
			time_zone: stored.time_zone,
			enabled: input.enabled,
			next_run_at: input.enabled
				? (nextRunsFromCron(input.cron, stored.time_zone, 1)[0] ?? null)
				: null,
			last_fire_time: null
		});
		const latest = (kind: JobKind): Job | null => {
			const jobs = this.jobs.filter(
				(entry) => entry.repositoryId === repository.id && entry.job.kind === kind
			);
			const last = jobs[jobs.length - 1];
			return last ? { ...last.job } : null;
		};
		return {
			repository_id: repository.id,
			maintenance_agent_id: repository.maintenance_agent_id ?? null,
			retention: schedule(stored.retention),
			check: schedule(stored.check),
			last_retention: latest('forget'),
			last_check: latest('check')
		};
	}

	// A snapshot list or a tree page needs a moment, so the screen shows the state `pending` first.
	private browse = new Map<
		string,
		{ readyAt: number; repositoryId: string; query?: SnapshotsQuery; page?: LsQueryRequest }
	>();
	private latestSnapshots = new Map<string, { job: string; fetchedAt: number }>();
	private storedPages = new Set<string>();
	private restoreRequests = new Map<string, RestoreRequest>();

	private pageKey(repositoryId: string, page: LsQueryRequest): string {
		return [
			repositoryId,
			page.snapshot_id,
			page.path ?? '',
			page.offset ?? 0,
			page.limit ?? 0
		].join('|');
	}

	private browseRepository(id: string, agentId?: string | null): Repository {
		const repository = this.repositories.find((item) => item.id === id);
		if (!repository) throw new Error('not found');
		if (!repository.initialized) throw problemError('conflict', 'id', 'conflict');
		const agent = agentId || repository.maintenance_agent_id || this.agents[0]?.id;
		if (!agent) throw problemError('agent_offline', 'agent_id', 'unknown');
		return repository;
	}

	private snapshotsView(
		jobId: string,
		params: SnapshotsParams | undefined,
		now: number
	): SnapshotsView {
		const entry = this.browse.get(jobId);
		if (!entry?.query) throw new Error('not found');
		const query = entry.query;
		const base = {
			job_id: jobId,
			agent_id: this.repositories.find((item) => item.id === entry.repositoryId)
				?.maintenance_agent_id,
			hosts: query.hosts ?? [],
			tags: query.tags ?? [],
			paths: query.paths ?? [],
			truncated: false,
			error_code: null
		};
		if (now < entry.readyAt) {
			return { ...base, state: 'pending', fetched_at: null, age_seconds: null, snapshots: [] };
		}
		const found = inRange(filterSnapshots(makeSnapshots(), query), params?.from, params?.to);
		return {
			...base,
			state: 'done',
			fetched_at: new Date(entry.readyAt).toISOString(),
			age_seconds: Math.round((now - entry.readyAt) / 1000),
			snapshots: found
		};
	}

	async startSnapshots(id: string, request: SnapshotsQuery): Promise<SnapshotsView> {
		this.browseRepository(id, request.agent_id);
		const job = `b_${this.browse.size + 1}`;
		const readyAt = Date.now() + 250;
		this.browse.set(job, { readyAt, repositoryId: id, query: request });
		this.latestSnapshots.set(id, { job, fetchedAt: readyAt });
		return this.snapshotsView(job, undefined, Date.now());
	}

	async getSnapshots(id: string, params?: SnapshotsParams): Promise<SnapshotsView> {
		if (!this.repositories.some((item) => item.id === id)) throw new Error('not found');
		const job = params?.job ?? this.latestSnapshots.get(id)?.job;
		if (!job) {
			return {
				state: 'empty',
				job_id: null,
				agent_id: null,
				fetched_at: null,
				age_seconds: null,
				truncated: false,
				hosts: [],
				tags: [],
				paths: [],
				error_code: null,
				snapshots: []
			};
		}
		return this.snapshotsView(job, params, Date.now());
	}

	private lsView(jobId: string, now: number, cached = false): LsView {
		const entry = this.browse.get(jobId);
		if (!entry?.page) throw new Error('not found');
		const page = entry.page;
		const base = {
			job_id: jobId,
			snapshot_id: page.snapshot_id,
			path: page.path ?? '',
			offset: page.offset ?? 0,
			limit: page.limit ?? 1000,
			cached,
			error_code: null
		};
		if (now < entry.readyAt) {
			return {
				...base,
				state: 'pending',
				fetched_at: null,
				last: false,
				next_offset: null,
				nodes: []
			};
		}
		const found = listDirectory(base.path, base.offset, base.limit);
		return { ...base, state: 'done', fetched_at: new Date(entry.readyAt).toISOString(), ...found };
	}

	async startLs(id: string, request: LsQueryRequest): Promise<LsView> {
		this.browseRepository(id, request.agent_id);
		const key = this.pageKey(id, request);
		const job = `b_${this.browse.size + 1}`;
		const stored = this.storedPages.has(key);
		this.browse.set(job, {
			readyAt: Date.now() + (stored ? 0 : 150),
			repositoryId: id,
			page: request
		});
		this.storedPages.add(key);
		return this.lsView(job, Date.now(), stored);
	}

	async getLs(id: string, job: string): Promise<LsView> {
		const entry = this.browse.get(job);
		if (!entry || entry.repositoryId !== id) throw new Error('not found');
		return this.lsView(job, Date.now());
	}

	async restoreSnapshot(id: string, request: RestoreRequest): Promise<Job> {
		this.browseRepository(id, request.agent_id);
		if (request.includes?.length && request.excludes?.length) {
			throw problemError('invalid_argument', 'excludes', 'invalid_body');
		}
		if (request.dry_run && request.verify) {
			throw problemError('invalid_argument', 'verify', 'invalid_body');
		}
		const job = this.startJob(id, 'restore', { agent_id: request.agent_id }, false);
		this.restoreRequests.set(job.id, request);
		return job;
	}

	async getJob(id: string): Promise<JobDetail> {
		const entry = this.jobs.find((item) => item.job.id === id);
		if (!entry) throw new Error('not found');
		// The mock reaches a terminal state after a short delay, so the dialog shows progress then a
		// result, the way the real job does.
		if (Date.now() >= entry.readyAt && !isTerminal(entry.job.status)) {
			const now = new Date().toISOString();
			entry.job.status = 'succeeded';
			entry.job.result_code = 'succeeded';
			entry.job.finished_at = now;
			entry.job.updated_at = now;
			if (entry.initializes) {
				this.repositories = this.repositories.map((repository) =>
					repository.id === entry.repositoryId ? { ...repository, initialized: true } : repository
				);
			}
		}
		const detail = detailOf(entry.job, Date.now());
		const request = this.restoreRequests.get(id);
		return request
			? {
					...detail,
					restore: {
						snapshot_id: request.snapshot_id,
						includes: request.includes ?? [],
						excludes: request.excludes ?? [],
						target: request.target,
						overwrite: request.overwrite,
						dry_run: request.dry_run ?? false,
						verify: request.verify ?? false
					}
				}
			: detail;
	}

	async getJobLogs(id: string, query?: JobLogQuery): Promise<JobLogPage> {
		const entry = this.jobs.find((item) => item.job.id === id);
		if (!entry) throw new Error('not found');
		return logPageOf(entry.job, query, Date.now());
	}

	private startJob(id: string, kind: JobKind, request?: JobActionRequest, initializes = true): Job {
		const repository = this.repositories.find((item) => item.id === id);
		if (!repository) throw new Error('not found');
		const agentId =
			request?.agent_id || repository.maintenance_agent_id || this.agents[0]?.id || '';
		if (!agentId) throw new Error('agent_offline');
		const now = new Date().toISOString();
		const job: Job = {
			id: `j_${this.jobs.length + 1}`,
			kind,
			repository_id: id,
			agent_id: agentId,
			status: 'sent',
			result_code: null,
			result_message: null,
			created_at: now,
			updated_at: now,
			finished_at: null,
			expires_at: null,
			plan_id: null,
			plan_name: null,
			agent_hostname: this.agents.find((item) => item.id === agentId)?.hostname ?? null,
			repository_name: repository.name,
			started_at: null,
			run_at: now,
			attempt: 0
		};
		this.jobs = [...this.jobs, { job, readyAt: Date.now() + 700, repositoryId: id, initializes }];
		return { ...job };
	}

	async listJobs(query?: JobQuery): Promise<JobListResponse> {
		const list = (value?: string) =>
			(value ?? '')
				.split(',')
				.map((item) => item.trim())
				.filter(Boolean);
		const plans = list(query?.plan_id);
		const repositories = list(query?.repository_id);
		const agents = list(query?.agent_id);
		const kinds = list(query?.kind);
		const key = query?.sort ?? 'created_at';
		const factor = (query?.order ?? 'desc') === 'desc' ? -1 : 1;
		const duration = (job: Job) =>
			job.started_at && job.finished_at
				? String(Date.parse(job.finished_at) - Date.parse(job.started_at)).padStart(15, '0')
				: '';
		const value = (job: Job): string =>
			key === 'started_at'
				? (job.started_at ?? '')
				: key === 'finished_at'
					? (job.finished_at ?? '')
					: key === 'duration'
						? duration(job)
						: key === 'status'
							? job.status
							: key === 'plan'
								? (job.plan_name ?? '')
								: key === 'host'
									? (job.agent_hostname ?? '')
									: job.created_at;
		const search = query?.q?.toLowerCase();
		const inGroup = (job: Job, group: JobGroup): boolean => {
			const warnings = job.result_code === 'succeeded_with_warnings';
			if (group === 'running') return job.status === 'running';
			if (group === 'failed') {
				return (
					(job.status === 'failed' || job.status === 'dead_letter') &&
					job.result_code !== 'cancelled'
				);
			}
			if (group === 'succeeded_with_warnings') return job.status === 'succeeded' && warnings;
			return job.status === 'succeeded' && !warnings;
		};
		const others = this.jobs
			.map((entry) => entry.job)
			.filter(
				(job) =>
					(plans.length === 0 || plans.includes(job.plan_id ?? '')) &&
					(repositories.length === 0 || repositories.includes(job.repository_id ?? '')) &&
					(agents.length === 0 || agents.includes(job.agent_id)) &&
					(kinds.length === 0 || kinds.includes(job.kind)) &&
					(!search ||
						[job.plan_name, job.agent_hostname, job.repository_name].some((name) =>
							name?.toLowerCase().includes(search)
						)) &&
					(!query?.from || job.created_at >= query.from) &&
					(!query?.to || job.created_at <= query.to)
			);
		const count = (group: JobGroup) => ({
			count: others.filter((job) => inGroup(job, group)).length,
			capped: false
		});
		// An unfinished job has no duration and no finish time: it is last in both orders.
		const rows = others
			.filter(
				(job) =>
					(!query?.status || job.status === query.status) &&
					(!query?.group || inGroup(job, query.group))
			)
			.sort((a, b) => {
				const [left, right] = [value(a), value(b)];
				if (!left !== !right) return left ? -1 : 1;
				return factor * left.localeCompare(right);
			});
		const limit = query?.limit ?? 50;
		const start = query?.cursor ? Number(query.cursor) : (query?.offset ?? 0);
		const page = rows.slice(start, start + limit);
		return {
			items: page.map((job) => ({ ...job })),
			next_cursor:
				query?.offset === undefined && start + limit < rows.length ? String(start + limit) : null,
			total: rows.length,
			total_capped: false,
			counts: query?.counts
				? {
						all: { count: others.length, capped: false },
						running: count('running'),
						failed: count('failed'),
						succeeded: count('succeeded'),
						succeeded_with_warnings: count('succeeded_with_warnings')
					}
				: null
		};
	}

	async cancelJob(id: string): Promise<Job> {
		const entry = this.jobs.find((item) => item.job.id === id);
		if (!entry) throw new Error('not found');
		if (isTerminal(entry.job.status)) throw problemError('conflict', 'id', 'conflict');
		const now = new Date().toISOString();
		if (entry.job.status === 'queued') {
			entry.job.status = 'failed';
			entry.job.result_code = 'cancelled';
			entry.job.finished_at = now;
		}
		entry.job.updated_at = now;
		return { ...entry.job };
	}

	async runPlan(id: string): Promise<Job> {
		const plan = this.plans.find((item) => item.id === id);
		if (!plan) throw new Error('not found');
		const now = new Date().toISOString();
		const job: Job = {
			id: `j_${this.jobs.length + 1}`,
			kind: 'backup',
			repository_id: plan.repository_id,
			repository_name: null,
			agent_id: plan.agent_id,
			agent_hostname: plan.agent_hostname,
			plan_id: plan.id,
			plan_name: plan.name,
			status: 'queued',
			result_code: null,
			result_message: null,
			created_at: now,
			updated_at: now,
			finished_at: null,
			started_at: null,
			expires_at: null,
			run_at: now,
			attempt: 0
		};
		this.jobs = [
			...this.jobs,
			{
				job,
				readyAt: Number.MAX_SAFE_INTEGER,
				repositoryId: plan.repository_id,
				initializes: false
			}
		];
		return { ...job };
	}

	async getJobLimitDefaults(): Promise<JobLimitDefaults> {
		return { stall_timeout_minutes: 60, max_duration_minutes: 2880 };
	}

	async listProfiles(): Promise<Profile[]> {
		return [...this.profiles];
	}

	async createProfile(request: CreateProfileRequest): Promise<ProfileResponse> {
		const now = new Date().toISOString();
		const profile: Profile = {
			id: `p_${this.profiles.length + 1}`,
			name: request.name,
			paths: request.paths ?? { all: [], windows: [], linux: [], macos: [] },
			excludes: request.excludes ?? [],
			exclude_files: request.exclude_files ?? [],
			tags: request.tags ?? [],
			options: request.options ?? {
				use_fs_snapshot: false,
				one_file_system: false,
				exclude_caches: false,
				limit_upload_kib: 0,
				limit_download_kib: 0,
				stall_timeout_minutes: 60,
				max_duration_minutes: 2880
			},
			scripts: request.scripts ?? [],
			parameters: (request.parameters ?? []).map((parameter) => ({
				...parameter,
				required: parameter.required ?? false,
				hidden: false
			})),
			retention: request.retention ?? null,
			check: request.check ?? null,
			created_at: now,
			updated_at: now,
			created_by: this.users[0].id
		};
		this.profiles = [...this.profiles, profile];
		return { profile, warnings: warningsFor(profile), plan_warnings: [] };
	}

	async updateProfile(id: string, request: UpdateProfileRequest): Promise<ProfileResponse> {
		const current = this.profiles.find((item) => item.id === id);
		if (!current) throw new Error('not found');
		const updated: Profile = {
			...current,
			parameters: request.parameters
				? request.parameters.map((parameter) => ({
						...parameter,
						required: parameter.required ?? false,
						hidden: false
					}))
				: current.parameters,
			name: request.name ?? current.name,
			paths: request.paths ?? { all: [], windows: [], linux: [], macos: [] },
			excludes: request.excludes ?? [],
			exclude_files: request.exclude_files ?? [],
			tags: request.tags ?? [],
			// An omitted limit keeps the stored value (ADR-0039).
			options: request.options
				? {
						...request.options,
						stall_timeout_minutes:
							request.options.stall_timeout_minutes ?? current.options?.stall_timeout_minutes,
						max_duration_minutes:
							request.options.max_duration_minutes ?? current.options?.max_duration_minutes
					}
				: current.options,
			scripts: request.scripts ?? [],
			retention: request.retention ?? null,
			check: request.check ?? null,
			updated_at: new Date().toISOString()
		};
		// A plan of the profile must keep a value for each required parameter (FR-PF-11).
		const broken = this.plans
			.filter((plan) => plan.profile_id === id)
			.filter((plan) => this.missingValues(plan, updated).length > 0);
		if (broken.length > 0) {
			const names = [...new Set(broken.flatMap((plan) => this.missingValues(plan, updated)))];
			throw this.plansRefusal(broken, names);
		}
		this.profiles = this.profiles.map((item) => (item.id === id ? updated : item));
		return { profile: updated, warnings: warningsFor(updated), plan_warnings: [] };
	}

	async profileUsage(id: string): Promise<UsageView> {
		if (!this.profiles.some((item) => item.id === id)) throw notFound();
		const plans = this.plans.filter((item) => item.profile_id === id);
		if (plans.length === 0) return { blocked_by: null, blockers: { items: [], total: 0 } };
		return {
			blocked_by: 'profile_in_use',
			blockers: {
				items: plans.slice(0, 10).map((item) => ({ kind: 'plan', id: item.id, name: item.name })),
				total: plans.length
			}
		};
	}

	async deleteProfile(id: string): Promise<void> {
		const usage = await this.profileUsage(id);
		if (usage.blocked_by) throw blockedError(usage);
		this.profiles = this.profiles.filter((item) => item.id !== id);
	}

	async getDashboard(): Promise<Dashboard> {
		return this.alertMock.dashboard({
			agents: this.agents,
			plans: this.plans,
			repositories: this.repositories,
			jobs: this.jobs.map((item) => item.job)
		});
	}

	async listAlerts(query?: AlertQuery): Promise<AlertListResponse> {
		return this.alertMock.listAlerts(query);
	}

	async listAlertRules(): Promise<AlertRule[]> {
		return this.alertMock.listAlertRules();
	}

	async updateAlertRules(request: UpdateAlertRulesRequest): Promise<AlertRule[]> {
		return this.alertMock.updateAlertRules(request);
	}

	async getHostInstallation(): Promise<HostInstallation> {
		return { ...this.hostInstallation };
	}

	async updateHostInstallation(request: HostInstallation): Promise<HostInstallation> {
		this.hostInstallation = { ...request };
		return this.getHostInstallation();
	}

	async listChannels(): Promise<ChannelList> {
		return this.alertMock.listChannels();
	}

	async createChannel(request: CreateChannelRequest): Promise<ChannelSaved> {
		return this.alertMock.createChannel(request);
	}

	async updateChannel(id: string, request: UpdateChannelRequest): Promise<ChannelSaved> {
		return this.alertMock.updateChannel(id, request);
	}

	async deleteChannel(id: string): Promise<void> {
		return this.alertMock.deleteChannel(id);
	}

	async testChannel(id: string): Promise<ChannelTestResult> {
		return this.alertMock.testChannel(id);
	}

	/// A plan for a host without the trust mode is refused with the typed reason (FR-HK-10).
	private checkScripts(profile: Profile, agent: Agent): void {
		const index = profile.scripts.findIndex(
			(script) =>
				agent.server_scripts !== 'enabled' ||
				!agent.script_interpreters.includes(script.interpreter)
		);
		if (index >= 0) {
			const reason = agent.server_scripts !== 'enabled' ? 'server_scripts_disabled' : 'unavailable';
			throw problemError('invalid_argument', `scripts[${index}]`, reason);
		}
	}

	/// The repository of a plan request (ADR-0047). An absent value is refused, as the server does.
	private planRepository(id: string | null | undefined): Repository {
		if (!id) throw problemError('invalid_argument', 'repository_id', 'empty');
		const repository = this.repositories.find((item) => item.id === id);
		if (!repository) throw problemError('invalid_argument', 'repository_id', 'unknown');
		return repository;
	}

	/// A local path lies on the disk of one host, so a plan of it runs on that host only (ADR-0046).
	private checkRepositoryHost(repository: Repository, agent: Agent): void {
		if (repository.backend.kind !== 'local') return;
		if (repository.maintenance_agent_id !== agent.id) {
			throw problemError('invalid_argument', 'agent_id', 'not_repository_host');
		}
	}

	async listSecrets(): Promise<Secret[]> {
		return this.scriptMock.listSecrets();
	}

	async createSecret(request: CreateSecretRequest): Promise<Secret> {
		return this.scriptMock.createSecret(request);
	}

	async replaceSecretValue(id: string): Promise<void> {
		this.scriptMock.replaceSecretValue(id);
	}

	async deleteSecret(id: string): Promise<void> {
		this.scriptMock.deleteSecret(id);
	}

	async listScriptTemplates(): Promise<ScriptTemplate[]> {
		return this.scriptMock.listScriptTemplates();
	}

	async createScriptTemplate(request: CreateScriptTemplateRequest): Promise<ScriptTemplate> {
		return this.scriptMock.createScriptTemplate(request);
	}

	async updateScriptTemplate(
		id: string,
		request: UpdateScriptTemplateRequest
	): Promise<ScriptTemplate> {
		return this.scriptMock.updateScriptTemplate(id, request);
	}

	async deleteScriptTemplate(id: string): Promise<void> {
		this.scriptMock.deleteScriptTemplate(id);
	}

	async listJobTemplates(): Promise<JobTemplate[]> {
		return this.scriptMock.listJobTemplates();
	}

	async createJobTemplate(request: CreateJobTemplateRequest): Promise<JobTemplate> {
		return this.scriptMock.createJobTemplate(request);
	}

	async updateJobTemplate(id: string, request: UpdateJobTemplateRequest): Promise<JobTemplate> {
		return this.scriptMock.updateJobTemplate(id, request);
	}

	async deleteJobTemplate(id: string): Promise<void> {
		this.scriptMock.deleteJobTemplate(id);
	}

	async listPlans(): Promise<Plan[]> {
		return [...this.plans];
	}

	async createPlan(request: CreatePlanRequest): Promise<PlanResponse> {
		const profile = this.profiles.find((item) => item.id === request.profile_id);
		const agent = this.agents.find((item) => item.id === request.agent_id);
		const repository = this.planRepository(request.repository_id);
		if (!profile) throw problemError('invalid_argument', 'profile_id', 'unknown');
		if (!agent || agent.status !== 'active') {
			throw problemError('invalid_argument', 'agent_id', 'unknown');
		}
		this.checkRepositoryHost(repository, agent);
		this.checkScripts(profile, agent);
		const now = new Date().toISOString();
		const plan: Plan = {
			id: `pl_${this.plans.length + 1}`,
			name: request.name,
			profile_id: request.profile_id,
			profile_name: profile.name,
			repository_id: repository.id,
			parameter_values: this.planValues(request.parameter_values ?? []),
			agent_id: request.agent_id,
			agent_hostname: agent.hostname,
			cron: request.cron,
			time_zone: request.time_zone,
			missed_run_policy: request.missed_run_policy,
			enabled: request.enabled ?? true,
			rpo_seconds: request.rpo_seconds ?? null,
			effective_rpo_seconds: request.rpo_seconds ?? 26 * 3600,
			next_run_at: request.enabled === false ? null : nextFireTime(request.cron, request.time_zone),
			last_fire_time: null,
			rpo_state: 'ok',
			created_at: now,
			updated_at: now
		};
		this.refuseMissingValues(plan, profile);
		this.plans = [...this.plans, plan];
		return { plan };
	}

	async updatePlan(id: string, request: UpdatePlanRequest): Promise<PlanResponse> {
		const current = this.plans.find((item) => item.id === id);
		if (!current) throw new Error('not found');
		const profile = this.profiles.find((item) => item.id === request.profile_id);
		const agent = this.agents.find((item) => item.id === request.agent_id);
		const repository = this.planRepository(request.repository_id);
		if (!profile) throw problemError('invalid_argument', 'profile_id', 'unknown');
		if (!agent || agent.status !== 'active') {
			throw problemError('invalid_argument', 'agent_id', 'unknown');
		}
		this.checkRepositoryHost(repository, agent);
		this.checkScripts(profile, agent);
		const enabled = request.enabled ?? true;
		const updated: Plan = {
			...current,
			name: request.name ?? current.name,
			profile_id: request.profile_id,
			profile_name: profile.name,
			repository_id: repository.id,
			parameter_values: this.planValues(request.parameter_values ?? []),
			agent_id: request.agent_id,
			agent_hostname: agent.hostname,
			cron: request.cron,
			time_zone: request.time_zone,
			missed_run_policy: request.missed_run_policy,
			enabled,
			rpo_seconds: request.rpo_seconds ?? null,
			effective_rpo_seconds: request.rpo_seconds ?? 26 * 3600,
			next_run_at: enabled ? nextFireTime(request.cron, request.time_zone) : null,
			updated_at: new Date().toISOString()
		};
		this.refuseMissingValues(updated, profile);
		this.plans = this.plans.map((item) => (item.id === id ? updated : item));
		return { plan: updated };
	}

	async deletePlan(id: string): Promise<void> {
		this.plans = this.plans.filter((item) => item.id !== id);
	}

	async nextRuns(id: string, count: number): Promise<NextRunsResponse> {
		const plan = this.plans.find((item) => item.id === id);
		if (!plan) throw new Error('not found');
		return {
			plan_id: id,
			time_zone: plan.time_zone,
			runs: nextRunsFromCron(plan.cron, plan.time_zone, count)
		};
	}

	async previewSchedule(request: PreviewScheduleRequest): Promise<SchedulePreviewResponse> {
		const count = request.count ?? 5;
		return {
			time_zone: request.time_zone,
			runs: nextRunsFromCron(request.cron, request.time_zone, count)
		};
	}

	// The mock has no YAML parser: it knows the two examples of the prompt by their exact text, and
	// it refuses any other text at its first position.
	async validateProfileImport(yaml: string): Promise<ProfileImportResponse> {
		const options = {
			use_fs_snapshot: false,
			one_file_system: false,
			exclude_caches: false,
			limit_upload_kib: 0,
			limit_download_kib: 0,
			priority: 'normal' as const,
			stall_timeout_minutes: 60,
			max_duration_minutes: 2880
		};
		const base = { excludes: [], exclude_files: [], tags: [], options, scripts: [], check: null };
		if (yaml === EXAMPLE_FILES) {
			return {
				profile: {
					...base,
					name: 'Site uploads',
					paths: { all: [], windows: [], linux: ['/srv/{{param.site}}/uploads'], macos: [] },
					excludes: ['*.tmp'],
					parameters: [
						{
							name: 'site',
							kind: 'text',
							required: true,
							description: 'Site directory under /srv',
							hidden: false
						}
					],
					retention: { keep_daily: 7, keep_weekly: 4 }
				},
				warnings: []
			};
		}
		if (yaml === EXAMPLE_SCRIPT) {
			return {
				profile: {
					...base,
					name: 'PostgreSQL app dump',
					paths: { all: [], windows: [], linux: ['/var/backups/restichub/app.dump'], macos: [] },
					parameters: [
						{
							name: 'app_pg_password',
							kind: 'secret',
							required: true,
							description: 'Password for the local PostgreSQL backup role',
							hidden: false
						}
					],
					scripts: [
						{
							name: 'Dump the app database',
							interpreter: 'bash',
							phase: 'before',
							timeout_seconds: 3600,
							failure_policy: 'abort_backup',
							env: [{ name: 'PGPASSWORD', kind: 'parameter', value: 'app_pg_password' }],
							body: EXAMPLE_SCRIPT.split('      body: |\n')[1].replace(/^ {8}/gm, '')
						}
					],
					retention: null
				},
				warnings: []
			};
		}
		throw new ApiError({
			status: 400,
			code: 'invalid_argument',
			title: 'Bad Request',
			field: 'yaml',
			reason: 'yaml_invalid',
			line: 1,
			column: 1
		});
	}

	async previewProfile(request: PreviewRequest): Promise<PreviewResponse> {
		const agent = this.agents.find((item) => item.id === request.agent_id);
		if (!agent) throw problemError('invalid_argument', 'agent_id', 'unknown');
		// The server ignores the draft of a caller without the profile write right and compiles
		// the stored profile, so a request without paths previews the stored settings.
		const stored = this.profiles.find((item) => item.id === request.profile_id);
		const settings = request.paths ? request : (stored ?? request);
		const paths = pathsForOs(settings, agent.os);
		if (paths.length === 0) {
			// The compiler refuses a target without a path for its operating system.
			throw problemError('invalid_argument', 'paths', 'empty');
		}
		const plan = this.plans.find(
			(item) => item.profile_id === request.profile_id && item.agent_id === request.agent_id
		);
		const found = request.repository_id ?? plan?.repository_id ?? null;
		if (found !== null && !this.repositories.some((item) => item.id === found)) {
			throw problemError('invalid_argument', 'repository_id', 'unknown');
		}
		// Without a stored profile or a plan of it, the steps carry no repository.
		const prefix = found === null ? [] : ['-r', 's3:https://s3.example.net/backups-prod'];
		const repositoryEnv =
			found === null
				? []
				: [{ name: 'RESTIC_REPOSITORY', value: 's3:https://s3.example.net/backups-prod' }];
		const options = settings.options;
		const backup = [
			'restic',
			...prefix,
			'backup',
			...(options?.one_file_system ? ['--one-file-system'] : []),
			...(settings.tags ?? []).map((tag) => `--tag=${tag}`),
			...(settings.excludes ?? []).map((pattern) => `--exclude=${pattern}`),
			'--',
			...paths
		].join(' ');
		const steps: PreviewResponse['steps'] = [
			{
				kind: 'backup',
				maintenance: false,
				command: backup,
				environment: [
					...repositoryEnv,
					{ name: 'RESTIC_PASSWORD', value: '***' },
					{ name: 'AWS_ACCESS_KEY_ID', value: '***' },
					{ name: 'AWS_SECRET_ACCESS_KEY', value: '***' }
				]
			}
		];
		const retention = settings.retention;
		if (retention) {
			const keep = [
				retention.keep_last ? `--keep-last=${retention.keep_last}` : '',
				retention.keep_daily ? `--keep-daily=${retention.keep_daily}` : '',
				retention.keep_weekly ? `--keep-weekly=${retention.keep_weekly}` : ''
			].filter(Boolean);
			if (keep.length > 0 || retention.keep_within) {
				steps.push({
					kind: 'forget',
					maintenance: true,
					command: [
						'restic',
						...prefix,
						'forget',
						...keep,
						...(retention.keep_within ? [`--keep-within=${retention.keep_within}`] : [])
					].join(' '),
					environment: [...repositoryEnv, { name: 'RESTIC_PASSWORD', value: '***' }]
				});
			}
		}
		if (settings.check) {
			steps.push({
				kind: 'check',
				maintenance: true,
				command: ['restic', ...prefix, 'check'].join(' '),
				environment: [...repositoryEnv, { name: 'RESTIC_PASSWORD', value: '***' }]
			});
		}
		return { repository_id: found, steps };
	}

	async listTenants(): Promise<Tenant[]> {
		return [...this.tenants];
	}
	async createTenant(request: CreateTenantRequest): Promise<Tenant> {
		const tenant: Tenant = {
			id: `t_${this.tenants.length + 1}`,
			name: request.name,
			status: 'active',
			created_at: new Date().toISOString(),
			user_count: 0,
			agent_count: 0,
			admin_state: 'none'
		};
		this.tenants = [...this.tenants, tenant];
		return tenant;
	}

	async listPlatformUsers(): Promise<PlatformUser[]> {
		return [...this.platformUsers];
	}

	async getPlatformUser(id: string): Promise<PlatformUserRecord> {
		const user = this.platformUsers.find((item) => item.id === id);
		if (!user) throw new ApiError({ status: 404, code: 'not_found', title: 'Not Found' });
		return {
			...user,
			memberships: user.memberships.map((member) => ({ ...member })),
			platform_admin_count: this.platformUsers.filter(
				(item) => item.platform_admin && !item.disabled
			).length
		};
	}

	async resetPlatformUserPassword(id: string, _request: ResetPasswordRequest): Promise<void> {
		void _request;
		if (!this.platformUsers.some((item) => item.id === id)) {
			throw new ApiError({ status: 404, code: 'not_found', title: 'Not Found' });
		}
	}

	async createPlatformUser(request: CreatePlatformUserRequest): Promise<PlatformUser> {
		if (
			this.platformUsers.some(
				(user) => user.username.toLowerCase() === request.username.toLowerCase()
			)
		) {
			throw new ApiError({
				status: 409,
				code: 'username_taken',
				title: 'Conflict',
				field: 'username'
			});
		}
		if (
			request.email &&
			this.platformUsers.some((user) => user.email?.toLowerCase() === request.email?.toLowerCase())
		) {
			throw new ApiError({ status: 409, code: 'email_taken', title: 'Conflict', field: 'email' });
		}
		const memberships = (request.memberships ?? []).map((membership) => ({
			tenant_id: membership.tenant_id,
			tenant_name: this.tenantName(membership.tenant_id),
			role: membership.role,
			disabled: false
		}));
		const user: PlatformUser = {
			id: `pu_${this.platformUsers.length + 1}`,
			username: request.username,
			display_name: request.display_name,
			email: request.email?.toLowerCase() ?? null,
			email_verified: false,
			disabled: false,
			platform_admin: request.platform_admin ?? false,
			memberships
		};
		this.platformUsers = [...this.platformUsers, user];
		return user;
	}

	async updatePlatformUser(id: string, patch: UpdateAccountRequest): Promise<void> {
		this.platformUsers = this.platformUsers.map((user) =>
			user.id === id
				? {
						...user,
						disabled: patch.disabled ?? user.disabled,
						email: patch.email ? patch.email.toLowerCase() : user.email,
						platform_admin: patch.platform_admin ?? user.platform_admin
					}
				: user
		);
	}

	async addPlatformMembership(id: string, request: MembershipInput): Promise<void> {
		this.platformUsers = this.platformUsers.map((user) => {
			if (user.id !== id || user.memberships.some((item) => item.tenant_id === request.tenant_id)) {
				return user;
			}
			return {
				...user,
				memberships: [
					...user.memberships,
					{
						tenant_id: request.tenant_id,
						tenant_name: this.tenantName(request.tenant_id),
						role: request.role,
						disabled: false
					}
				].sort((a, b) => a.tenant_name.localeCompare(b.tenant_name))
			};
		});
	}

	async setPlatformMembershipRole(
		id: string,
		tenantId: string,
		request: SetRoleRequest
	): Promise<void> {
		this.platformUsers = this.platformUsers.map((user) =>
			user.id === id
				? {
						...user,
						memberships: user.memberships.map((item) =>
							item.tenant_id === tenantId ? { ...item, role: request.role } : item
						)
					}
				: user
		);
	}

	async removePlatformMembership(id: string, tenantId: string): Promise<void> {
		this.platformUsers = this.platformUsers.map((user) =>
			user.id === id
				? { ...user, memberships: user.memberships.filter((item) => item.tenant_id !== tenantId) }
				: user
		);
	}

	private tenantName(id: string): string {
		return this.tenants.find((tenant) => tenant.id === id)?.name ?? id;
	}

	async suspendTenant(id: string): Promise<void> {
		this.setTenantStatus(id, 'suspended');
	}

	async resumeTenant(id: string): Promise<void> {
		this.setTenantStatus(id, 'active');
	}

	async deleteTenant(id: string): Promise<void> {
		// The control plane deletes a tenant with a status change, not with a row removal.
		this.setTenantStatus(id, 'deleted');
	}

	private setTenantStatus(id: string, status: Tenant['status']): Tenant {
		const tenant = this.tenants.find((item) => item.id === id);
		if (!tenant) throw new Error('not found');
		tenant.status = status;
		return tenant;
	}

	async listAudit(query: AuditQuery): Promise<AuditPage> {
		const limit = query.limit ?? 20;
		let items = [...this.audit];
		if (query.action) items = items.filter((item) => item.action.includes(query.action as string));
		if (query.actor_type) items = items.filter((item) => item.actor_type === query.actor_type);
		if (query.actor_id)
			items = items.filter((item) => item.actor_id?.includes(query.actor_id as string));
		if (query.object_type) items = items.filter((item) => item.object_type === query.object_type);
		if (query.object_id)
			items = items.filter((item) => item.object_id?.includes(query.object_id as string));
		if (query.from) items = items.filter((item) => item.occurred_at >= (query.from as string));
		if (query.to) items = items.filter((item) => item.occurred_at <= (query.to as string));
		const search = query.q?.toLowerCase();
		if (search) {
			items = items.filter((item) =>
				[item.action, item.object_name, item.actor_name].some((text) =>
					text?.toLowerCase().includes(search)
				)
			);
		}
		items.sort((a, b) => (a.occurred_at < b.occurred_at ? 1 : -1));

		const start = query.cursor ? Number(query.cursor) : (query.offset ?? 0);
		const page = items.slice(start, start + limit);
		const nextIndex = start + limit;
		return {
			items: page,
			next_cursor:
				query.offset === undefined && nextIndex < items.length ? String(nextIndex) : null,
			total: items.length,
			total_capped: false
		};
	}

	async listPlatformAudit(query: AuditQuery): Promise<AuditPage> {
		return this.listAudit(query);
	}
}

export const mockApi = new MockApiService();
