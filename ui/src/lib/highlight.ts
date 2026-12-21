// A small tokenizer for the code editor overlay. It colors text only; it never validates.
// The server parses YAML and scripts, so a wrong color has no effect on the data.

import type { ScriptInterpreter } from '#lib/api/index.ts';

export type Language = 'yaml' | 'shell' | 'powershell';

export type TokenKind =
	'comment' | 'string' | 'number' | 'keyword' | 'variable' | 'key' | 'atom' | 'meta';

export type Token = { text: string; kind?: TokenKind };

type Rule = { re: RegExp; kind?: TokenKind | ((text: string) => TokenKind | undefined) };

class Tokens {
	readonly list: Token[] = [];

	push(text: string, kind?: TokenKind) {
		if (text === '') return;
		const last = this.list.at(-1);
		if (last && last.kind === kind) last.text += text;
		else this.list.push(kind ? { text, kind } : { text });
	}
}

function scan(src: string, rules: Rule[]): Token[] {
	const out = new Tokens();
	let pos = 0;
	outer: while (pos < src.length) {
		for (const { re, kind } of rules) {
			re.lastIndex = pos;
			const match = re.exec(src);
			if (match && match[0] !== '') {
				const text = match[0];
				out.push(text, typeof kind === 'function' ? kind(text) : kind);
				pos += text.length;
				continue outer;
			}
		}
		out.push(src[pos]);
		pos += 1;
	}
	return out.list;
}

const SHELL_KEYWORDS = new Set(
	'if then else elif fi for while until do done case esac in function select return exit local export readonly set unset shift break continue trap'.split(
		' '
	)
);

const SHELL_RULES: Rule[] = [
	{ re: /\s+/y },
	{ re: /(?<![^\s;|&(])#[^\n]*/y, kind: 'comment' },
	{ re: /'[^']*'?/y, kind: 'string' },
	{ re: /"(?:[^"\\]|\\[\s\S])*"?/y, kind: 'string' },
	{ re: /\$(?:\{[^}\n]*\}|[A-Za-z_]\w*|[0-9#?$!@*-])/y, kind: 'variable' },
	{ re: /[A-Za-z_][\w-]*/y, kind: (word) => (SHELL_KEYWORDS.has(word) ? 'keyword' : undefined) },
	{ re: /\d+\b/y, kind: 'number' }
];

const PS_KEYWORDS = new Set(
	'begin break catch class continue data do dynamicparam else elseif end exit filter finally for foreach function if in param process return switch throw trap try until using while'.split(
		' '
	)
);

const PS_OPERATORS = new Set(
	'eq ne gt ge lt le like notlike match notmatch contains notcontains in notin not and or xor band bor bnot is isnot as replace split join f'.split(
		' '
	)
);

const PS_RULES: Rule[] = [
	{ re: /\s+/y },
	{ re: /<#[\s\S]*?(?:#>|$)/y, kind: 'comment' },
	{ re: /#[^\n]*/y, kind: 'comment' },
	{ re: /@'\n[\s\S]*?(?:\n'@|$)/y, kind: 'string' },
	{ re: /@"\n[\s\S]*?(?:\n"@|$)/y, kind: 'string' },
	{ re: /'(?:[^']|'')*'?/y, kind: 'string' },
	{ re: /"(?:[^"`]|`[\s\S]|"")*"?/y, kind: 'string' },
	{ re: /\$(?:\{[^}\n]*\}|[A-Za-z_]\w*(?::[A-Za-z_]\w*)?|[?^$_])/y, kind: 'variable' },
	{
		re: /(?<![\w-])-[A-Za-z]+/y,
		kind: (word) => (PS_OPERATORS.has(word.slice(1).toLowerCase()) ? 'keyword' : undefined)
	},
	{
		re: /[A-Za-z_][\w]*(?:-[A-Za-z]\w*)*/y,
		kind: (word) => (PS_KEYWORDS.has(word.toLowerCase()) ? 'keyword' : undefined)
	},
	{ re: /\d+(?:\.\d+)?\b/y, kind: 'number' }
];

const YAML_ATOM = /^(?:true|false|null|yes|no|on|off|~)$/i;
const YAML_NUMBER = /^[-+]?(?:\d[\d_]*(?:\.\d*)?(?:e[-+]?\d+)?|\.inf|\.nan|0x[\da-f]+|0o[0-7]+)$/i;
const YAML_KEY =
	/(?:"(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s#'"{}[\],&*!|>][^#'"]*?)(?=\s*:(?:\s|$))/y;

function sticky(re: RegExp, line: string, pos: number): string | undefined {
	re.lastIndex = pos;
	return re.exec(line)?.[0];
}

// Returns the indent that the content of an opened block scalar must exceed, or null.
function yamlLine(line: string, out: Tokens): number | null {
	let pos = 0;
	const take = (re: RegExp, kind?: TokenKind): boolean => {
		const text = sticky(re, line, pos);
		if (!text) return false;
		out.push(text, kind);
		pos += text.length;
		return true;
	};

	take(/\s+/y);
	if (take(/(?:---|\.\.\.)(?=\s|$)/y, 'meta')) take(/\s+/y);
	if (take(/#.*/y, 'comment')) return null;

	let node = pos;
	while (sticky(/-(?=\s|$)/y, line, pos)) {
		node = pos;
		take(/-/y);
		take(/\s+/y);
	}
	const key = sticky(YAML_KEY, line, pos);
	if (key) {
		node = pos;
		out.push(key, 'key');
		pos += key.length;
		take(/\s*:/y);
		take(/\s+/y);
	}

	while (take(/[&*!][^\s]*/y, 'meta')) take(/\s+/y);

	const opener = sticky(/[|>][-+0-9]*(?=\s|$)/y, line, pos);
	if (opener) {
		out.push(opener, 'meta');
		pos += opener.length;
		take(/\s+/y);
		take(/#.*/y, 'comment');
		out.push(line.slice(pos));
		return node;
	}

	if (!take(/"(?:[^"\\]|\\.)*"?|'(?:[^']|'')*'?/y, 'string')) {
		const comment = /(?:^|\s)#/.exec(line.slice(pos));
		const end = comment ? pos + comment.index : line.length;
		const value = line.slice(pos, end);
		const scalar = value.trimEnd();
		const kind = /^[[{]/.test(scalar)
			? undefined
			: YAML_ATOM.test(scalar)
				? 'atom'
				: YAML_NUMBER.test(scalar)
					? 'number'
					: 'string';
		out.push(scalar, kind);
		out.push(value.slice(scalar.length));
		pos = end;
	}
	take(/\s+/y);
	take(/#.*/y, 'comment');
	out.push(line.slice(pos));
	return null;
}

function yaml(src: string): Token[] {
	const out = new Tokens();
	let block: number | null = null;
	src.split('\n').forEach((line, index) => {
		if (index > 0) out.push('\n');
		if (block !== null) {
			const indent = line.length - line.trimStart().length;
			if (line.trim() === '' || indent > block) {
				out.push(line);
				return;
			}
		}
		block = yamlLine(line, out);
	});
	return out.list;
}

export function highlight(src: string, language: Language | undefined): Token[] {
	switch (language) {
		case 'yaml':
			return yaml(src);
		case 'shell':
			return scan(src, SHELL_RULES);
		case 'powershell':
			return scan(src, PS_RULES);
		case undefined:
			return src === '' ? [] : [{ text: src }];
	}
}

export function scriptLanguage(interpreter: ScriptInterpreter): Language | undefined {
	switch (interpreter) {
		case 'bash':
		case 'sh':
			return 'shell';
		case 'powershell':
			return 'powershell';
		case 'cmd':
			return undefined;
	}
}
