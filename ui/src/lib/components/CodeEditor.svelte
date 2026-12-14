<script lang="ts">
	import Field from './ui/Field.svelte';
	import Button from './ui/Button.svelte';
	import { t } from '#lib/i18n/index.ts';
	import { highlight, type Language } from '#lib/highlight.ts';

	let {
		value = $bindable(''),
		label,
		help,
		error,
		id,
		language,
		readonly = false,
		required = false
	}: {
		value?: string;
		label?: string;
		help?: string;
		error?: string;
		id?: string;
		language?: Language;
		readonly?: boolean;
		required?: boolean;
	} = $props();

	// The fewest lines that the editor shows.
	const MIN_LINES = 6;

	const uid = $props.id();
	const editorId = $derived(id ?? `rh-code-${uid}`);
	const helpId = $derived(`${editorId}-help`);
	const errorId = $derived(`${editorId}-error`);
	const describedBy = $derived(error ? errorId : help ? helpId : undefined);
	const lineCount = $derived(value.split('\n').length);
	const numbers = $derived(
		Array.from({ length: Math.max(lineCount, MIN_LINES) }, (_, index) => index + 1).join('\n')
	);
	// The extra newline keeps the last empty line visible.
	const tokens = $derived(highlight(`${value}\n`, language));

	let shell = $state<HTMLDivElement>();
	let fullscreen = $state(false);
	// iOS Safari has no element full screen.
	const canFullscreen = typeof document !== 'undefined' && document.fullscreenEnabled;

	function toggleFullscreen() {
		if (document.fullscreenElement) void document.exitFullscreen();
		else void shell?.requestFullscreen();
	}
</script>

<Field {label} {help} {error} for={editorId} {required} {helpId} {errorId}>
	<div
		class="code-shell"
		bind:this={shell}
		onfullscreenchange={() => (fullscreen = document.fullscreenElement === shell)}
	>
		<div class="code" class:code--invalid={Boolean(error)}>
			<pre class="code__gutter" aria-hidden="true">{numbers}</pre>
			<div class="code__area">
				<pre
					class="code__view"
					aria-hidden="true">{#each tokens as token, index (index)}{#if token.kind}<span
								class="tok--{token.kind}">{token.text}</span
							>{:else}{token.text}{/if}{/each}</pre>
				<textarea
					id={editorId}
					class="code__text"
					bind:value
					rows="1"
					cols="1"
					wrap="off"
					spellcheck="false"
					autocapitalize="off"
					autocomplete="off"
					aria-invalid={error ? 'true' : undefined}
					aria-describedby={describedBy}
					aria-label={label ? undefined : t('scripts.body')}
					{readonly}
					{required}></textarea>
			</div>
		</div>
		<div class="code__footer">
			<p class="code__count">{t('scripts.lines', { count: lineCount })}</p>
			{#if canFullscreen}
				<Button
					variant="ghost"
					size="sm"
					icon={fullscreen ? 'minimize' : 'maximize'}
					onclick={toggleFullscreen}
				>
					{fullscreen ? t('code.exitFullscreen') : t('code.fullscreen')}
				</Button>
			{/if}
		</div>
	</div>
</Field>

<style>
	.code-shell:fullscreen {
		display: flex;
		flex-direction: column;
		gap: var(--rh-space-2);
		padding: var(--rh-space-4);
		background-color: var(--rh-color-canvas);
	}

	.code {
		display: grid;
		grid-template-columns: auto 1fr;
		max-height: 420px;
		overflow: auto;
		border: var(--rh-border-width) solid var(--rh-color-border);
		border-radius: var(--rh-radius-md);
		background-color: var(--rh-color-code-bg);
		font-family: var(--rh-font-mono);
		font-size: var(--rh-font-size-sm);
		line-height: 1.6;
	}

	.code-shell:fullscreen .code {
		flex: 1;
		max-height: none;
	}

	.code:focus-within {
		border-color: var(--rh-color-focus);
		box-shadow: 0 0 0 3px var(--rh-color-focus-ring);
	}

	.code--invalid {
		border-color: var(--rh-color-danger-text);
	}

	.code__gutter {
		margin: 0;
		padding: var(--rh-space-2) var(--rh-space-2) var(--rh-space-2) var(--rh-space-3);
		position: sticky;
		inset-inline-start: 0;
		z-index: 1;
		min-width: 40px;
		border-inline-end: var(--rh-border-width) solid var(--rh-color-border);
		background-color: var(--rh-color-code-bg);
		color: var(--rh-color-text-subtle);
		font: inherit;
		text-align: end;
		user-select: none;
	}

	/* The view sizes the area and draws the colors; the transparent textarea on top takes input. */
	.code__area {
		display: grid;
	}

	.code__view,
	.code__text {
		grid-area: 1 / 1;
		box-sizing: border-box;
		margin: 0;
		padding: var(--rh-space-2) var(--rh-space-3);
		border: 0;
		font: inherit;
		line-height: inherit;
		white-space: pre;
		tab-size: 4;
	}

	.code__view {
		/* Room for the caret at the end of the longest line, so the textarea never scrolls on its own. */
		padding-inline-end: calc(var(--rh-space-3) + 2ch);
		color: var(--rh-color-text);
		pointer-events: none;
	}

	.code__text {
		width: 100%;
		height: 100%;
		min-width: 0;
		min-height: 0;
		outline: none;
		background: transparent;
		color: transparent;
		caret-color: var(--rh-color-text);
		overflow: hidden;
		resize: none;
	}

	.code__text::selection {
		background-color: var(--rh-color-focus-ring);
	}

	.tok--comment {
		color: var(--rh-color-syntax-comment);
	}

	.tok--string {
		color: var(--rh-color-syntax-string);
	}

	.tok--number,
	.tok--atom {
		color: var(--rh-color-syntax-number);
	}

	.tok--keyword {
		color: var(--rh-color-syntax-keyword);
	}

	.tok--key,
	.tok--variable {
		color: var(--rh-color-syntax-variable);
	}

	.tok--meta {
		color: var(--rh-color-syntax-meta);
	}

	.code__footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--rh-space-2);
		margin-top: var(--rh-space-1);
	}

	.code__count {
		margin: 0;
		color: var(--rh-color-text-subtle);
		font-size: var(--rh-font-size-xs);
	}
</style>
