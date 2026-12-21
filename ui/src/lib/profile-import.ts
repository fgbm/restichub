/*
 * The model of the profile import page: the prompt for an AI assistant, the safe error report, the
 * read of a YAML file and the positions in the document (AC-PF-11, AC-PF-14).
 */
import { fieldError } from '#lib/api/index.ts';
import type { ApiProblem, HookPhase, ProfilePaths } from '#lib/api/index.ts';
import { t, tErrorCode, tErrorReason } from '#lib/i18n/index.ts';
import { PHASES } from '#lib/scripts.ts';
import EXAMPLE_FILES from './examples/profile.yaml?raw';
import EXAMPLE_SCRIPT from './examples/profile-script.yaml?raw';

export const IMPORT_FORMAT = 'restichub/profile/v1';

// The examples are invented and hold no data of the installation (AC-PF-14). A server test checks
// these files with the real validator.
export { EXAMPLE_FILES, EXAMPLE_SCRIPT };

/**
 * The prompt for an AI assistant. The fields follow the rights of the person: without the script
 * right the prompt has no script fields and says so (AC-PF-13). It holds only the format rules, the
 * invented examples and the task that the person typed.
 */
export function importPrompt(options: { scripts: boolean; task: string }): string {
	const parts = [t('pi.prompt.intro'), t('pi.prompt.fields')];
	parts.push(options.scripts ? t('pi.prompt.scripts') : t('pi.prompt.noScripts'));
	parts.push(t('pi.prompt.avoid'), t('pi.prompt.example'), EXAMPLE_FILES.trimEnd());
	if (options.scripts) parts.push(t('pi.prompt.scriptExample'), EXAMPLE_SCRIPT.trimEnd());
	const task = options.task.trim();
	if (task) parts.push(`${t('pi.prompt.task')}\n${task}`);
	return parts.join('\n\n');
}

// The names that a field path of the format can hold. A segment outside this set can be a key that
// the document itself brought, so the report leaves the whole path out.
const FIELD_NAMES = new Set([
	'yaml',
	'format',
	'profile',
	'name',
	'paths',
	'all',
	'linux',
	'windows',
	'macos',
	'by_os',
	'excludes',
	'exclude_files',
	'tags',
	'options',
	'one_file_system',
	'exclude_caches',
	'use_fs_snapshot',
	'priority',
	'limit_upload_kib',
	'limit_download_kib',
	'stall_timeout_minutes',
	'max_duration_minutes',
	'parameters',
	'kind',
	'required',
	'default_value',
	'description',
	'retention',
	'keep_last',
	'keep_hourly',
	'keep_daily',
	'keep_weekly',
	'keep_monthly',
	'keep_yearly',
	'keep_within',
	'keep_tags',
	'group_by',
	'filter',
	'hosts',
	'check',
	'read_data_subset',
	'scripts',
	'interpreter',
	'phase',
	'timeout_seconds',
	'failure_policy',
	'body',
	'env',
	'value',
	'hooks',
	'template_id'
]);

const CODE = /^[a-z][a-z0-9_]{0,63}$/;

/** The field path when each of its segments is a name of the format, else `undefined`. */
export function safeField(field: string | undefined): string | undefined {
	if (!field) return undefined;
	const safe = field.split('.').every((part) => {
		const match = /^([a-z_]+)(?:\[\d+\])*$/.exec(part);
		return match !== null && FIELD_NAMES.has(match[1]);
	});
	return safe ? field : undefined;
}

function safeCode(code: string | undefined): string | undefined {
	return code && CODE.test(code) ? code : undefined;
}

/** The catalog text of a refusal. A text that takes a value from the problem is left out. */
function catalogHint(problem: ApiProblem): string | undefined {
	const text =
		tErrorReason(safeCode(problem.reason)) ??
		(problem.code === 'invalid_argument' ? undefined : tErrorCode(safeCode(problem.code)));
	return text && !/\{\w+\}/.test(text) ? text : undefined;
}

/** The message of a refusal on the page, with the values that the server named. */
export function problemMessage(problem: ApiProblem): string {
	if (problem.field) return fieldError(problem, problem.field) ?? problem.title;
	return tErrorCode(problem.code) ?? problem.title;
}

export function positionText(problem: ApiProblem): string | undefined {
	if (!problem.line) return undefined;
	return problem.column
		? t('pi.error.position', { line: problem.line, column: problem.column })
		: t('pi.error.line', { line: problem.line });
}

/**
 * The error report for the AI assistant. It holds only the format version, the position, a field
 * path of known names, the codes and a catalog text. It never holds a value or a text of the
 * document, nor the title of the server, which can quote the parser (AC-PF-14).
 */
export function errorReport(problem: ApiProblem): string {
	const lines = [t('pi.copy.lead'), `format: ${IMPORT_FORMAT}`];
	const position = positionText(problem);
	if (position) lines.push(position);
	const field = safeField(problem.field);
	if (field) lines.push(`field: ${field}`);
	const code = safeCode(problem.code);
	if (code) lines.push(`code: ${code}`);
	const reason = safeCode(problem.reason);
	if (reason) lines.push(`reason: ${reason}`);
	const hint = catalogHint(problem);
	if (hint) lines.push(`hint: ${hint}`);
	return lines.join('\n');
}

/** The text offset of a line and a column from 1. The column counts characters, not UTF-16 units. */
export function offsetOf(text: string, line: number, column = 1): number {
	let start = 0;
	for (let current = 1; current < line; current += 1) {
		const next = text.indexOf('\n', start);
		if (next < 0) return text.length;
		start = next + 1;
	}
	const end = text.indexOf('\n', start);
	const chars = Array.from(text.slice(start, end < 0 ? text.length : end));
	return start + chars.slice(0, Math.max(column - 1, 0)).join('').length;
}

/** A pasted answer in a Markdown code block. The server does not take YAML out of other text. */
export function hasMarkdownFence(text: string): boolean {
	return /^\s*```/.test(text);
}

export type FileProblem = 'type' | 'size' | 'encoding';

// The JSON body limit of the check route. A larger file cannot pass, and the page does not read it.
export const MAX_FILE_BYTES = 3 * 1024 * 1024;

export async function readYamlFile(
	file: File
): Promise<{ text: string } | { problem: FileProblem }> {
	if (!/\.ya?ml$/i.test(file.name)) return { problem: 'type' };
	if (file.size > MAX_FILE_BYTES) return { problem: 'size' };
	try {
		return { text: new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer()) };
	} catch {
		return { problem: 'encoding' };
	}
}

/** The scripts in the sequence of the job: by phase, then by their place in the list. */
export function executionOrder<T extends { phase: HookPhase }>(scripts: readonly T[]): T[] {
	return PHASES.flatMap((phase) => scripts.filter((script) => script.phase === phase));
}

/** A path that holds a whole disk. */
export function isBroadPath(path: string): boolean {
	return /^(\/\*?|[A-Za-z]:[\\/]?\*?|\\\\?)$/.test(path.trim());
}

export type OsScope = 'all' | 'linux' | 'windows' | 'macos';

/** The operating systems that the profile has paths for. */
export function osScope(paths: ProfilePaths): OsScope[] {
	if ((paths.all ?? []).length > 0) return ['all'];
	return (['linux', 'windows', 'macos'] as const).filter((os) => (paths[os] ?? []).length > 0);
}
