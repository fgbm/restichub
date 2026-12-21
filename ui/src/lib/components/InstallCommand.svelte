<script lang="ts">
	import { onMount } from 'svelte';
	import { ApiError, service } from '#lib/api/index.ts';
	import type { ResticSource } from '#lib/api/index.ts';
	import { t, tErrorCode } from '#lib/i18n/index.ts';
	import {
		agentPackages,
		installCommand,
		registerCommand,
		type HostOs
	} from '#lib/install-command.ts';
	import { Alert, Button, CommandField, Disclosure, Tabs } from './ui/index.ts';

	let {
		token,
		force = false,
		os
	}: {
		/** Without a token the command upgrades the agent of a known host. */
		token?: string;
		force?: boolean;
		/** The operating system of a known host. */
		os?: HostOs;
	} = $props();

	const RUN_TEXT = { linux: 'install.run.linux', windows: 'install.run.windows' } as const;

	let selected = $state<string>();
	const tab = $derived(selected ?? os ?? 'linux');

	let origin = $state('');
	let resticSource = $state<ResticSource | null>(null);
	let error = $state<string | null>(null);

	async function load(): Promise<void> {
		error = null;
		try {
			resticSource = (await service.getHostInstallation()).restic_source;
		} catch (cause) {
			error =
				cause instanceof ApiError ? (tErrorCode(cause.code) ?? cause.title) : t('table.error');
		}
	}

	onMount(() => {
		origin = window.location.origin;
		void load();
	});

	const options = $derived(resticSource ? { origin, token, force, resticSource } : null);
</script>

{#if error}
	<Alert tone="danger" title={error}>
		<Button size="sm" onclick={load}>{t('common.retry')}</Button>
	</Alert>
{:else if options}
	{#if !token}
		{@render command(tab as HostOs, false)}
	{:else}
		<Tabs
			label={t('install.os')}
			items={[
				{ value: 'linux', label: t('install.linux') },
				{ value: 'windows', label: t('install.windows') }
			]}
			bind:value={() => tab, (value) => (selected = value)}
		>
			{#snippet children(value)}
				{@render command(value as HostOs, true)}
			{/snippet}
		</Tabs>
	{/if}
{/if}

{#snippet command(target: HostOs, byHand: boolean)}
	{#if options}
		<div class="install">
			<p>{t(RUN_TEXT[target])}</p>
			<CommandField value={installCommand(target, options)} />
			{#if byHand}
				<Disclosure label={t('install.byHand')}>
					<p>
						{t('install.package')}
						{#each agentPackages[target] as item, index (item.path)}{index > 0 ? ' · ' : ' '}<a
								href={item.path}
								rel="external"
								download>{item.arch}</a
							>{/each}
					</p>
					<p>{t('install.packageRun')}</p>
					<CommandField value={registerCommand(target, options)} />
				</Disclosure>
			{/if}
		</div>
	{/if}
{/snippet}

<style>
	.install {
		display: flex;
		flex-direction: column;
		gap: var(--rh-space-3);
	}

	.install p {
		margin: 0;
	}
</style>
