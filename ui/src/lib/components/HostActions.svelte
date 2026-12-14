<script lang="ts">
	import { ApiError, fieldError, service } from '#lib/api/index.ts';
	import type { Agent, ApiProblem, EnrollmentTokenCreated } from '#lib/api/index.ts';
	import InstallCommand from './InstallCommand.svelte';
	import { Alert, Button, ConfirmDialog, Dialog, TagInput, TextField } from './ui/index.ts';
	import { t, tErrorCode } from '#lib/i18n/index.ts';
	import { focusFirstInvalid } from '#lib/form.ts';
	import { relativeTime } from '#lib/format.ts';
	import { MAX_LABEL, labelProblem } from '#lib/host-labels.ts';
	import { hostOs } from '#lib/install-command.ts';
	import { pushToast } from '#lib/stores/toasts.svelte.ts';

	// The host name the control plane accepts (validate_display_name).
	const HOSTNAME_MAX_LENGTH = 128;

	let { onchanged }: { onchanged: () => void | Promise<void> } = $props();

	let editTarget = $state<Agent | null>(null);
	let editOpen = $state(false);
	let saving = $state(false);
	let editSubmitted = $state(false);
	let editName = $state('');
	let editLabels = $state<string[]>([]);
	let editError = $state<string | null>(null);
	let editProblem = $state<ApiProblem | null>(null);

	let revokeTarget = $state<Agent | null>(null);
	let revokeOpen = $state(false);
	let revoking = $state(false);

	let reregisterTarget = $state<Agent | null>(null);
	let reregisterOpen = $state(false);
	let reregistering = $state(false);
	let reregisterToken = $state<EnrollmentTokenCreated | null>(null);
	let reregisterTokenOpen = $state(false);

	let replaceTarget = $state<Agent | null>(null);
	let replaceOpen = $state(false);
	let replacing = $state(false);

	const nameLength = $derived(Array.from(editName.trim()).length);
	const nameValid = $derived(nameLength >= 1 && nameLength <= HOSTNAME_MAX_LENGTH);
	const nameFieldError = $derived(
		nameLength > HOSTNAME_MAX_LENGTH
			? t('hosts.hostnameTooLong')
			: editSubmitted && nameLength === 0
				? t('reason.empty')
				: fieldError(editProblem, 'hostname')
	);

	function messageOf(problem: unknown): string {
		if (problem instanceof ApiError) return tErrorCode(problem.code) ?? problem.title;
		return t('table.error');
	}

	export function openEdit(agent: Agent): void {
		editTarget = agent;
		editName = agent.hostname;
		editLabels = [...agent.labels];
		editError = null;
		editProblem = null;
		editSubmitted = false;
		editOpen = true;
	}

	export function openReregister(agent: Agent): void {
		reregisterTarget = agent;
		reregisterOpen = true;
	}

	export function openReplace(agent: Agent): void {
		replaceTarget = agent;
		replaceOpen = true;
	}

	export function openRevoke(agent: Agent): void {
		revokeTarget = agent;
		revokeOpen = true;
	}

	async function saveHost(): Promise<void> {
		if (!editTarget) return;
		editSubmitted = true;
		if (focusFirstInvalid([['host-name', !nameValid]])) return;
		saving = true;
		editError = null;
		editProblem = null;
		try {
			await service.editAgent(editTarget.id, { hostname: editName.trim(), labels: editLabels });
			pushToast('success', t('hosts.saved'));
			editOpen = false;
			await onchanged();
		} catch (problem) {
			editProblem = problem instanceof ApiError ? problem.problem : null;
			editError =
				nameLength > HOSTNAME_MAX_LENGTH ||
				fieldError(editProblem, 'hostname') ||
				fieldError(editProblem, 'labels')
					? null
					: messageOf(problem);
		} finally {
			saving = false;
		}
	}

	async function confirmReregister(): Promise<void> {
		if (!reregisterTarget) return;
		reregistering = true;
		try {
			reregisterToken = await service.reenrollAgent(reregisterTarget.id);
			reregisterOpen = false;
			reregisterTokenOpen = true;
			await onchanged();
		} catch (problem) {
			pushToast('danger', messageOf(problem));
		} finally {
			reregistering = false;
		}
	}

	// The token value is shown once. Clear it whenever the dialog closes.
	$effect(() => {
		if (!reregisterTokenOpen) reregisterToken = null;
	});

	async function confirmReplace(): Promise<void> {
		const old = replaceTarget?.possible_duplicate_of;
		if (!replaceTarget || !old) return;
		replacing = true;
		try {
			const moved = await service.replaceAgent(replaceTarget.id, old.id);
			pushToast('success', t('hosts.replaced', { plans: moved.plans_moved }));
			replaceOpen = false;
			replaceTarget = null;
			await onchanged();
		} catch (problem) {
			pushToast('danger', messageOf(problem));
		} finally {
			replacing = false;
		}
	}

	async function confirmRevoke(): Promise<void> {
		if (!revokeTarget) return;
		revoking = true;
		try {
			await service.revokeAgent(revokeTarget.id);
			pushToast('success', t('hosts.revoked'));
			revokeOpen = false;
			revokeTarget = null;
			await onchanged();
		} catch (problem) {
			pushToast('danger', messageOf(problem));
		} finally {
			revoking = false;
		}
	}
</script>

<ConfirmDialog
	bind:open={reregisterOpen}
	title={t('hosts.reregisterTitle')}
	message={t('hosts.reregisterBody', { name: reregisterTarget?.hostname ?? '' })}
	confirmLabel={t('hosts.reregisterCreate')}
	cancelLabel={t('common.cancel')}
	loading={reregistering}
	onConfirm={confirmReregister}
/>

<Dialog bind:open={reregisterTokenOpen} size="lg" title={t('hosts.reregisterTokenTitle')}>
	{#if reregisterToken}
		<Alert tone="attention" icon="key" title={t('hosts.commandOnce')}>
			{t('hosts.reregisterNote', { name: reregisterTarget?.hostname ?? '' })}
		</Alert>
		<InstallCommand token={reregisterToken.token} force os={hostOs(reregisterTarget?.os ?? '')} />
	{/if}
	{#snippet footer()}
		<Button variant="primary" onclick={() => (reregisterTokenOpen = false)}>
			{t('common.done')}
		</Button>
	{/snippet}
</Dialog>

<ConfirmDialog
	bind:open={replaceOpen}
	title={t('hosts.replaceTitle')}
	message={t('hosts.replaceBody', {
		old: replaceTarget?.possible_duplicate_of?.hostname ?? '',
		oldSeen: replaceTarget?.possible_duplicate_of?.last_seen_at
			? relativeTime(replaceTarget.possible_duplicate_of.last_seen_at)
			: t('common.never'),
		newSeen: replaceTarget?.last_seen_at
			? relativeTime(replaceTarget.last_seen_at)
			: t('common.never')
	})}
	confirmLabel={t('hosts.replace')}
	cancelLabel={t('common.cancel')}
	tone="danger"
	loading={replacing}
	onConfirm={confirmReplace}
/>

<Dialog bind:open={editOpen} size="sm" title={t('hosts.editTitle')} onsubmit={saveHost}>
	{#if editError}
		<Alert tone="danger" title={editError} />
	{/if}
	<TextField
		id="host-name"
		label={t('hosts.hostname')}
		help={t('hosts.hostnameHint')}
		error={nameFieldError}
		bind:value={editName}
		maxlength={HOSTNAME_MAX_LENGTH}
		required
	/>
	<TagInput
		id="host-edit-labels"
		label={t('hosts.labels')}
		error={fieldError(editProblem, 'labels')}
		bind:value={editLabels}
		placeholder={t('hosts.labelsPlaceholder')}
		mono
		maxLength={MAX_LABEL}
		check={labelProblem}
	/>
	{#snippet footer()}
		<Button onclick={() => (editOpen = false)}>{t('common.cancel')}</Button>
		<Button type="submit" variant="primary" loading={saving}>
			{t('common.save')}
		</Button>
	{/snippet}
</Dialog>

<Dialog bind:open={revokeOpen} size="sm" icon="octagon" title={t('hosts.revokeTitle')}>
	<p>
		{t('hosts.revokeBody', { name: revokeTarget?.hostname ?? '' })}
	</p>
	{#snippet footer()}
		<Button onclick={() => (revokeOpen = false)}>{t('common.cancel')}</Button>
		<Button variant="danger" loading={revoking} onclick={confirmRevoke}>
			{t('hosts.revoke')}
		</Button>
	{/snippet}
</Dialog>
