import { describe, expect, it } from 'vitest';
import { highlight, scriptLanguage, type Language, type TokenKind } from './highlight.ts';

function kinds(src: string, language: Language): [string, TokenKind][] {
	return highlight(src, language).flatMap((token) =>
		token.kind ? [[token.text, token.kind] as [string, TokenKind]] : []
	);
}

describe('highlight', () => {
	it('keeps the text unchanged', () => {
		const src = 'a: "x" # c\nrun: |\n  echo $HOME\n';
		for (const language of ['yaml', 'shell', 'powershell'] as const) {
			expect(
				highlight(src, language)
					.map((token) => token.text)
					.join('')
			).toBe(src);
		}
		expect(highlight('', undefined)).toEqual([]);
	});

	it('colors YAML keys, scalars and comments', () => {
		expect(kinds('name: db # main\nport: 5432\nkeep: true\n- tag: "a: b"\n', 'yaml')).toEqual([
			['name', 'key'],
			['db', 'string'],
			['# main', 'comment'],
			['port', 'key'],
			['5432', 'number'],
			['keep', 'key'],
			['true', 'atom'],
			['tag', 'key'],
			['"a: b"', 'string']
		]);
	});

	it('leaves a YAML block scalar as plain text until the indent drops', () => {
		const src =
			'scripts:\n  - body: |\n      key: not a key\n\n      # not a comment\n    timeout: 60\n';
		expect(kinds(src, 'yaml')).toEqual([
			['scripts', 'key'],
			['body', 'key'],
			['|', 'meta'],
			['timeout', 'key'],
			['60', 'number']
		]);
	});

	it('closes a block scalar of a sequence item at the item indent', () => {
		expect(kinds('- |\n  text: x\n- key: 1\n', 'yaml')).toEqual([
			['|', 'meta'],
			['key', 'key'],
			['1', 'number']
		]);
	});

	it('colors shell keywords, variables, strings and comments', () => {
		expect(kinds('if [ -d "$DIR" ]; then # check\n  echo ${HOME}#x $1\nfi\n', 'shell')).toEqual([
			['if', 'keyword'],
			['"$DIR"', 'string'],
			['then', 'keyword'],
			['# check', 'comment'],
			['${HOME}', 'variable'],
			['$1', 'variable'],
			['fi', 'keyword']
		]);
	});

	it('colors PowerShell operators, variables, here-strings and block comments', () => {
		const src = '<# note #>\nif ($env:A -eq \'x\') { Write-Error @"\nline\n"@ }\nexit 1\n';
		expect(kinds(src, 'powershell')).toEqual([
			['<# note #>', 'comment'],
			['if', 'keyword'],
			['$env:A', 'variable'],
			['-eq', 'keyword'],
			["'x'", 'string'],
			['@"\nline\n"@', 'string'],
			['exit', 'keyword'],
			['1', 'number']
		]);
	});

	it('maps each interpreter to a language', () => {
		expect(scriptLanguage('bash')).toBe('shell');
		expect(scriptLanguage('sh')).toBe('shell');
		expect(scriptLanguage('powershell')).toBe('powershell');
		expect(scriptLanguage('cmd')).toBeUndefined();
	});
});
