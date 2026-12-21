/*
 * The profile import model: the prompt (AC-PF-13, AC-PF-14), the safe error report (AC-PF-14), the
 * read of a file (AC-PF-11) and the positions in the document (AC-PF-12).
 */
import { afterEach, describe, expect, it } from 'vitest';
import type { ApiProblem } from '#lib/api/index.ts';
import { setLocale } from '#lib/i18n/index.ts';
import {
	EXAMPLE_FILES,
	EXAMPLE_SCRIPT,
	errorReport,
	executionOrder,
	importPrompt,
	isBroadPath,
	offsetOf,
	osScope,
	readYamlFile,
	safeField
} from './profile-import';

afterEach(() => setLocale('en'));

describe('AC-PF-14 the prompt', () => {
	it('ac_pf_14_the_prompt_starts_without_a_role', () => {
		setLocale('ru');
		expect(importPrompt({ scripts: true, task: '' })).toMatch(/^Собери один профиль ResticHub\. /);
		setLocale('en');
		const prompt = importPrompt({ scripts: true, task: '' });
		expect(prompt).toMatch(/^Make one ResticHub profile\. /);
		expect(prompt).not.toMatch(/admin|operator|viewer/i);
	});

	it('ac_pf_14_the_prompt_keeps_the_parameter_reference_and_the_examples', () => {
		const prompt = importPrompt({ scripts: false, task: '' });
		expect(prompt).toContain('{{param.site}}');
		expect(prompt).toContain(EXAMPLE_FILES.trimEnd());
		expect(EXAMPLE_FILES.startsWith('format: restichub/profile/v1\n')).toBe(true);
	});

	it('ac_pf_14_the_task_goes_to_the_end_and_an_empty_task_adds_nothing', () => {
		const prompt = importPrompt({ scripts: false, task: '  Back up /srv/www  ' });
		expect(prompt.endsWith('Task:\nBack up /srv/www')).toBe(true);
		expect(importPrompt({ scripts: false, task: ' ' })).not.toContain('Task:');
	});
});

describe('AC-PF-13 the script fields follow the right', () => {
	it('ac_pf_13_the_script_right_adds_the_script_fields_and_the_secret_rule', () => {
		const prompt = importPrompt({ scripts: true, task: '' });
		expect(prompt).toContain(
			'interpreter (powershell or cmd for Windows, bash or sh for Linux and macOS)'
		);
		expect(prompt).toContain('kind: parameter');
		expect(prompt).toContain(EXAMPLE_SCRIPT.trimEnd());
	});

	it('ac_pf_13_without_the_right_the_prompt_says_that_scripts_are_not_available', () => {
		const prompt = importPrompt({ scripts: false, task: '' });
		expect(prompt).toContain('The field scripts is not available.');
		expect(prompt).not.toContain('interpreter (');
		expect(prompt).not.toContain(EXAMPLE_SCRIPT.trimEnd());
	});
});

describe('AC-PF-14 the error report', () => {
	const marker = 'MARKER_7f3a';

	it('ac_pf_14_the_report_holds_the_codes_and_the_position_only', () => {
		const problem: ApiProblem = {
			status: 400,
			code: 'invalid_argument',
			title: `unknown field \`${marker}\` at line 4`,
			field: 'profile.paths.linux[0]',
			reason: 'parameter_not_declared',
			parameters: [marker],
			line: 4,
			column: 7
		};
		const report = errorReport(problem);
		expect(report).toContain('format: restichub/profile/v1');
		expect(report).toContain('Line 4, column 7');
		expect(report).toContain('field: profile.paths.linux[0]');
		expect(report).toContain('code: invalid_argument');
		expect(report).toContain('reason: parameter_not_declared');
		expect(report).not.toContain(marker);
	});

	it('ac_pf_14_a_field_with_a_key_of_the_document_is_left_out', () => {
		const report = errorReport({
			status: 400,
			code: 'invalid_argument',
			title: 'Bad Request',
			field: `profile.${marker.toLowerCase()}`,
			reason: 'yaml_unknown_field'
		});
		expect(report.toLowerCase()).not.toContain(marker.toLowerCase());
		expect(report).toContain('hint: The format does not have this field.');
		expect(safeField('profile.scripts[2].env[0].value')).toBe('profile.scripts[2].env[0].value');
		expect(safeField('profile.paths.linux[0] x')).toBeUndefined();
	});

	it('ac_pf_14_a_code_that_is_not_snake_case_is_left_out', () => {
		const report = errorReport({ status: 400, code: `Bad ${marker}`, title: 'x' });
		expect(report).not.toContain(marker);
	});
});

describe('AC-PF-12 the position in the document', () => {
	it('ac_pf_12_the_offset_counts_lines_and_characters_from_one', () => {
		const text = 'a: 1\nимя: "😀x"\nc: 3';
		expect(offsetOf(text, 1, 1)).toBe(0);
		expect(offsetOf(text, 2, 1)).toBe(5);
		expect(text.slice(offsetOf(text, 2, 8))).toMatch(/^x/);
		expect(offsetOf(text, 9, 1)).toBe(text.length);
		expect(offsetOf(text, 1, 99)).toBe(4);
	});
});

describe('AC-PF-11 the file', () => {
	it('ac_pf_11_reads_a_utf8_yaml_file_without_the_byte_order_mark', async () => {
		const file = new File(['\uFEFFformat: restichub/profile/v1\n'], 'a.YML');
		expect(await readYamlFile(file)).toEqual({ text: 'format: restichub/profile/v1\n' });
	});

	it('ac_pf_11_refuses_another_extension_and_text_that_is_not_utf8', async () => {
		expect(await readYamlFile(new File(['x'], 'a.json'))).toEqual({ problem: 'type' });
		const latin1 = new File([new Uint8Array([0x6e, 0x61, 0x6d, 0x65, 0xe9])], 'a.yaml');
		expect(await readYamlFile(latin1)).toEqual({ problem: 'encoding' });
	});

	it('ac_pf_11_refuses_a_file_above_the_body_limit_without_a_read', async () => {
		const file = new File(['x'], 'big.yaml');
		Object.defineProperty(file, 'size', { value: 3 * 1024 * 1024 + 1 });
		expect(await readYamlFile(file)).toEqual({ problem: 'size' });
	});
});

describe('the result view', () => {
	it('orders the scripts by phase, then by their place', () => {
		const order = executionOrder([
			{ phase: 'finally' as const, n: 1 },
			{ phase: 'before' as const, n: 2 },
			{ phase: 'after' as const, n: 3 },
			{ phase: 'before' as const, n: 4 }
		]).map((script) => script.n);
		expect(order).toEqual([2, 4, 3, 1]);
	});

	it('marks a whole disk and finds the operating systems of the paths', () => {
		expect(['/', 'C:\\', 'd:/', '/*'].every(isBroadPath)).toBe(true);
		expect(isBroadPath('/srv')).toBe(false);
		expect(osScope({ all: [], linux: ['/srv'], windows: [], macos: [] })).toEqual(['linux']);
		expect(osScope({ all: ['/srv'], linux: ['/x'], windows: [], macos: [] })).toEqual(['all']);
	});
});
