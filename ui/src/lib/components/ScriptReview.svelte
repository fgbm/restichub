<script lang="ts">
	import type { ParameterKind, ScriptDef, ScriptEnv } from '#lib/api/index.ts';
	import { Badge, Button, Checkbox, SidePanel } from './ui/index.ts';
	import { t } from '#lib/i18n/index.ts';
	import type { MessageKey } from '#lib/i18n/index.ts';
	import { executionOrder } from '#lib/profile-import.ts';

	interface ReviewParameter {
		name: string;
		kind: ParameterKind;
		required: boolean;
		default_value?: string;
	}

	let {
		open = $bindable(false),
		scripts,
		parameters,
		onconfirm
	}: {
		open?: boolean;
		/** The scripts as the save sends them. */
		scripts: ScriptDef[];
		parameters: ReviewParameter[];
		onconfirm: () => void;
	} = $props();

	let confirmed = $state(false);
	let missing = $state(false);

	// Each opening asks again: the confirmation is for the version on the screen (AC-PF-13).
	$effect(() => {
		if (open) {
			confirmed = false;
			missing = false;
		}
	});

	const ordered = $derived(executionOrder(scripts));

	function isSecret(variable: ScriptEnv): boolean {
		if (variable.kind === 'secret_ref') return true;
		return (
			variable.kind === 'parameter' &&
			parameters.some(
				(parameter) => parameter.name === variable.value && parameter.kind === 'secret'
			)
		);
	}

	function source(variable: ScriptEnv): string {
		if (variable.kind === 'parameter')
			return t('pe.review.fromParameter', { name: variable.value });
		if (variable.kind === 'secret_ref') return t('pe.review.fromSecret');
		return t('pe.review.fromText', { value: variable.value });
	}

	function details(script: ScriptDef): string {
		const timeout = script.timeout_seconds
			? t('pe.review.timeout', { count: script.timeout_seconds })
			: t('pe.review.timeoutDefault');
		return [
			t(`scripts.interpreter.${script.interpreter}` as MessageKey),
			timeout,
			t(`scripts.policy.${script.failure_policy}` as MessageKey)
		].join(' · ');
	}

	function confirm(): void {
		missing = !confirmed;
		if (confirmed) onconfirm();
	}
</script>

<SidePanel bind:open title={t('pe.review.title')} subtitle={t('pe.review.subtitle')}>
	<div class="review">
		<ol class="scripts">
			{#each ordered as script, index (index)}
				{@const env = script.env ?? []}
				<li class="script">
					<div class="head">
						<span class="name">{index + 1}. {script.name}</span>
						<Badge tone="info">{t(`profiles.hooks.phase.${script.phase}` as MessageKey)}</Badge>
						{#if env.some(isSecret)}
							<Badge tone="warning" icon="key">{t('pe.review.secret')}</Badge>
						{/if}
					</div>
					<p class="muted">{details(script)}</p>
					<div class="muted">{t('pe.review.variables')}</div>
					{#if env.length > 0}
						<ul class="list">
							{#each env as variable (variable.name)}
								<li><span class="mono">{variable.name}</span> ← {source(variable)}</li>
							{/each}
						</ul>
					{:else}
						<p class="muted">{t('pe.review.noVariables')}</p>
					{/if}
					<pre class="body">{script.body}</pre>
				</li>
			{/each}
		</ol>
		{#if parameters.length > 0}
			<div>
				<div class="muted">{t('pe.review.parameters')}</div>
				<ul class="list">
					{#each parameters as parameter (parameter.name)}
						<li>
							<span class="mono">{parameter.name}</span> ·
							{t(`parameters.kind.${parameter.kind}` as MessageKey)} ·
							{parameter.required ? t('pe.review.required') : t('pe.review.optional')}
							{#if parameter.default_value}
								· <span class="mono">{parameter.default_value}</span>
							{/if}
						</li>
					{/each}
				</ul>
			</div>
		{/if}
	</div>
	{#snippet footer()}
		<div class="foot">
			<Checkbox id="review-confirm" label={t('pe.review.confirm')} bind:checked={confirmed} />
			{#if missing && !confirmed}
				<p class="error" role="alert">{t('pe.review.needConfirm')}</p>
			{/if}
			<div>
				<Button variant="primary" onclick={confirm}>{t('pe.review.save')}</Button>
			</div>
		</div>
	{/snippet}
</SidePanel>

<style>
	.review,
	.foot {
		display: flex;
		flex-direction: column;
		gap: var(--rh-space-3);
	}

	.scripts {
		display: flex;
		flex-direction: column;
		gap: var(--rh-space-4);
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.script {
		display: flex;
		flex-direction: column;
		gap: var(--rh-space-2);
	}

	.head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rh-space-2);
	}

	.name {
		font-weight: var(--rh-font-weight-semibold);
	}

	.muted {
		margin: 0;
		color: var(--rh-color-text-muted);
		font-size: var(--rh-font-size-sm);
	}

	.list {
		margin: 0;
		padding-left: var(--rh-space-4);
		font-size: var(--rh-font-size-sm);
	}

	.mono,
	.body {
		font-family: var(--rh-font-mono);
	}

	.body {
		margin: 0;
		padding: var(--rh-space-2);
		overflow-x: auto;
		border-radius: var(--rh-radius-sm);
		background-color: var(--rh-color-surface-sunken, var(--rh-color-control-bg));
		font-size: var(--rh-font-size-sm);
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}

	.error {
		margin: 0;
		color: var(--rh-color-danger-text);
		font-size: var(--rh-font-size-sm);
	}
</style>
