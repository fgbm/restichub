<script lang="ts">
	import Button from './Button.svelte';
	import { t } from '#lib/i18n/index.ts';

	// A longer word, for example a URL, can break inside.
	const UNBROKEN_WORD = 42;

	let { value }: { value: string } = $props();

	let copied = $state(false);

	async function copy(): Promise<void> {
		try {
			await navigator.clipboard.writeText(value);
			copied = true;
			setTimeout(() => {
				copied = false;
			}, 1500);
		} catch {
			copied = false;
		}
	}
</script>

<div class="command">
	<code class="command__text">
		{#each value.split(' ') as word, index (index)}{index > 0 ? ' ' : ''}<span
				class:command__word={word.length < UNBROKEN_WORD}>{word}</span
			>{/each}
	</code>
	<div class="command__copy">
		<Button size="sm" icon={copied ? 'check' : 'copy'} onclick={copy}>
			{copied ? t('common.copied') : t('common.copy')}
		</Button>
	</div>
</div>

<style>
	.command {
		border: var(--rh-border-width) solid var(--rh-color-border);
		border-radius: var(--rh-radius-md);
		background-color: var(--rh-color-canvas-subtle);
	}

	.command__text {
		display: block;
		padding: var(--rh-space-3);
		color: var(--rh-color-text);
		font-family: var(--rh-font-mono);
		font-size: var(--rh-font-size-sm);
		line-height: 1.5;
		overflow-wrap: anywhere;
	}

	.command__word {
		white-space: nowrap;
	}

	.command__copy {
		display: flex;
		justify-content: flex-end;
		padding: 0 var(--rh-space-2) var(--rh-space-2);
	}
</style>
