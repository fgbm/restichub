<script lang="ts">
	import { onMount } from 'svelte';
	import { ApiError, service } from '#lib/api/index.ts';
	import { Page } from '#lib/components/layout/index.ts';
	import { Alert, Button, Panel, Skeleton, SwitchField } from '#lib/components/ui/index.ts';
	import { t, tErrorCode } from '#lib/i18n/index.ts';
	import { showSkeleton } from '#lib/skeleton.svelte.ts';
	import { pushToast } from '#lib/stores/toasts.svelte.ts';

	let fromControlPlane = $state(false);
	let loading = $state(true);
	let loaded = $state(false);
	let saving = $state(false);
	let error = $state<string | null>(null);
	const skeleton = showSkeleton(() => loading);

	function messageOf(cause: unknown): string {
		if (cause instanceof ApiError) return tErrorCode(cause.code) ?? cause.title;
		return t('table.error');
	}

	onMount(async () => {
		try {
			const settings = await service.getHostInstallation();
			fromControlPlane = settings.restic_source === 'control_plane';
			loaded = true;
		} catch (cause) {
			error = messageOf(cause);
		} finally {
			loading = false;
		}
	});

	async function save(): Promise<void> {
		saving = true;
		error = null;
		try {
			await service.updateHostInstallation({
				restic_source: fromControlPlane ? 'control_plane' : 'github'
			});
			pushToast('success', t('hostInstallation.saved'));
		} catch (cause) {
			error = messageOf(cause);
		} finally {
			saving = false;
		}
	}
</script>

<Page title={t('hostInstallation.title')} description={t('hostInstallation.description')}>
	{#snippet actions()}
		{#if loaded}
			<Button variant="primary" loading={saving} onclick={save}>{t('common.save')}</Button>
		{/if}
	{/snippet}

	{#if error}
		<Alert tone="danger" title={error} />
	{/if}

	{#if loaded}
		<Panel>
			<SwitchField
				label={t('hostInstallation.fromControlPlane')}
				help={t('hostInstallation.fromControlPlaneHelp')}
				bind:checked={fromControlPlane}
			/>
		</Panel>
		<p class="note">{t('hostInstallation.note')}</p>
	{:else if loading && skeleton()}
		<Panel><Skeleton variant="row" /></Panel>
	{/if}
</Page>

<style>
	.note {
		margin: 0;
		color: var(--rh-color-text-muted);
		font-size: var(--rh-font-size-sm);
	}
</style>
