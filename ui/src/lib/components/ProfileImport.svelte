<script lang="ts">
	import { tick } from 'svelte';
	import { ApiError, service } from '#lib/api/index.ts';
	import type { ApiProblem, ProfileImportDraft, ProfileImportResponse } from '#lib/api/index.ts';
	import CodeEditor from './CodeEditor.svelte';
	import { RecordPage, SummaryPanel } from './layout/index.ts';
	import { Alert, Button, ConfirmDialog, Field, Panel, SidePanel } from './ui/index.ts';
	import type { KeyValueItem } from './ui/index.ts';
	import { t } from '#lib/i18n/index.ts';
	import { latest } from '#lib/latest.ts';
	import { SUMMARY_ORDER, draftFromProfile, retentionParts, summarize } from '#lib/profile-form.ts';
	import {
		errorReport,
		hasMarkdownFence,
		importPrompt,
		isBroadPath,
		offsetOf,
		osScope,
		positionText,
		problemMessage,
		readYamlFile
	} from '#lib/profile-import.ts';
	import type { FileProblem, OsScope } from '#lib/profile-import.ts';
	import { SECTION_TITLES, warningText } from '#lib/profile-warnings.ts';
	import { hasRole } from '#lib/stores/session.svelte.ts';
	import { pushToast } from '#lib/stores/toasts.svelte.ts';

	let { onopen }: { onopen: (profile: ProfileImportDraft) => void } = $props();

	const YAML_ID = 'import-yaml';
	const OS_LABELS: Record<OsScope, string> = {
		all: '',
		linux: 'Linux',
		windows: 'Windows',
		macos: 'macOS'
	};
	const FILE_PROBLEMS: Record<FileProblem, 'pi.file.type' | 'pi.file.size' | 'pi.file.encoding'> = {
		type: 'pi.file.type',
		size: 'pi.file.size',
		encoding: 'pi.file.encoding'
	};

	const canWrite = $derived(hasRole('admin', 'operator'));
	// Code that runs on a host needs the Admin role (ADR-0037), so only then the prompt names scripts.
	const canEditScripts = $derived(hasRole('admin', 'platform_admin'));

	// The document and the task live only in this page: nothing stores them (AC-PF-14).
	let yaml = $state('');
	let task = $state('');
	let promptOpen = $state(false);
	const prompt = $derived(importPrompt({ scripts: canEditScripts, task }));

	let fileInput = $state<HTMLInputElement>();
	let fileProblem = $state<FileProblem | null>(null);
	let pendingFile = $state<{ name: string; text: string } | null>(null);
	let replaceOpen = $state(false);

	interface Checked {
		text: string;
		result?: ProfileImportResponse;
		problem?: ApiProblem;
		message?: string;
	}
	let checking = $state(false);
	let emptyError = $state(false);
	let checked = $state<Checked | null>(null);
	const requests = latest();
	// A result belongs to the text that the server checked. An edit makes it void.
	const fresh = $derived(checked && checked.text === yaml ? checked : null);
	const stale = $derived(checked !== null && checked.text !== yaml);

	// The clipboard needs a secure context and the consent of the browser.
	async function copy(text: string, done: string): Promise<void> {
		try {
			if (!navigator.clipboard) throw new Error('no clipboard');
			await navigator.clipboard.writeText(text);
			pushToast('success', done);
		} catch {
			pushToast('danger', t('pi.copyFailed'));
		}
	}

	function messageOf(problem: ApiProblem): string {
		if (problem.status === 403) return t('pi.error.forbidden');
		if (problem.status === 413) return t('error.payload_too_large');
		return problemMessage(problem);
	}

	async function focusYaml(problem?: ApiProblem): Promise<void> {
		await tick();
		const area = document.getElementById(YAML_ID);
		if (!(area instanceof HTMLTextAreaElement)) return;
		area.focus();
		if (problem?.line) {
			const at = offsetOf(area.value, problem.line, problem.column);
			area.setSelectionRange(at, at);
		}
	}

	async function check(): Promise<void> {
		fileProblem = null;
		emptyError = yaml.trim() === '';
		if (emptyError) {
			checked = null;
			void focusYaml();
			return;
		}
		const text = yaml;
		const current = requests.start();
		checking = true;
		try {
			const result = await service.validateProfileImport(text);
			if (!current()) return;
			checked = { text, result };
		} catch (error) {
			if (!current()) return;
			checked =
				error instanceof ApiError
					? { text, problem: error.problem }
					: { text, message: t('table.error') };
			if (checked.problem && text === yaml) void focusYaml(checked.problem);
		} finally {
			if (current()) checking = false;
		}
	}

	async function pickFile(event: Event & { currentTarget: HTMLInputElement }): Promise<void> {
		const file = event.currentTarget.files?.[0];
		event.currentTarget.value = '';
		if (!file) return;
		const read = await readYamlFile(file);
		if ('problem' in read) {
			fileProblem = read.problem;
			return;
		}
		fileProblem = null;
		// The file must not drop a text that the person pasted or changed.
		if (yaml.trim() !== '' && yaml !== read.text) {
			pendingFile = { name: file.name, text: read.text };
			replaceOpen = true;
			return;
		}
		yaml = read.text;
	}

	function replaceText(): void {
		if (pendingFile) yaml = pendingFile.text;
		pendingFile = null;
		replaceOpen = false;
	}

	const draft = $derived(fresh?.result ? draftFromProfile(fresh.result.profile) : null);

	const scopeText = $derived.by(() => {
		const scope = fresh?.result ? osScope(fresh.result.profile.paths) : [];
		if (scope[0] === 'all') return t('pi.scope.all');
		if (scope.length === 1) return t('pi.scope.only', { os: OS_LABELS[scope[0]] });
		return scope.map((os) => OS_LABELS[os]).join(' · ');
	});

	const resultItems = $derived.by<KeyValueItem[]>(() => {
		if (!draft || !fresh?.result) return [];
		const scripts = fresh.result.profile.scripts;
		const summaries = summarize(draft, {
			before: scripts.filter((script) => script.phase === 'before').length,
			after: scripts.filter((script) => script.phase !== 'before').length
		});
		return [
			{ key: 'scope', label: t('pi.result.scope'), value: scopeText },
			...SUMMARY_ORDER.map((key) => ({
				key,
				label: t(SECTION_TITLES[key]),
				value: summaries[key].text
			}))
		];
	});

	const allPaths = $derived.by(() => {
		const paths = fresh?.result?.profile.paths;
		if (!paths) return [];
		return [paths.all, paths.linux, paths.windows, paths.macos].flatMap((list) => list ?? []);
	});
	// Two operating systems can name the same root, and one line is enough for it.
	const broadPaths = $derived([...new Set(allPaths.filter(isBroadPath))]);
	const retention = $derived(draft?.enabled.retention ? retentionParts(draft) : []);
	const requiredNames = $derived(
		(fresh?.result?.profile.parameters ?? [])
			.filter((parameter) => parameter.required)
			.map((parameter) => parameter.name)
	);
	// The scope line already says which systems have no paths.
	const warningTexts = $derived([
		...new Set(
			(fresh?.result?.warnings ?? [])
				.filter((warning) => !(warning.field === 'paths' && warning.reason === 'empty'))
				.map(warningText)
		)
	]);
</script>

<RecordPage
	title={t('pi.title')}
	description={t('profiles.description')}
	unsaved={yaml.trim() !== '' || task.trim() !== ''}
>
	{#snippet side()}
		{#if fresh?.result}
			<SummaryPanel title={t('pi.result.title')} items={resultItems}>
				<p class="muted">{t('pi.result.valid')}</p>
				{#if allPaths.length > 0}
					<div>
						<div class="label">{t('pi.result.paths')}</div>
						<ul class="paths">
							{#each allPaths as path, index (index)}
								<li class:broad={isBroadPath(path)}>{path}</li>
							{/each}
						</ul>
					</div>
				{/if}
				{#each broadPaths as path (path)}
					<Alert variant="inline" tone="attention" title={t('pi.result.broad', { path })} />
				{/each}
				{#if retention.length > 0}
					<Alert
						variant="inline"
						tone="attention"
						title={t('pi.result.retention', { rules: retention.join(', ') })}
					/>
				{/if}
				{#if requiredNames.length > 0}
					<Alert
						variant="inline"
						tone="info"
						title={t('pi.result.required', { names: requiredNames.join(', ') })}
					/>
				{/if}
				{#if fresh.result.profile.scripts.length > 0}
					<Alert
						variant="inline"
						tone="attention"
						title={t('pi.result.scripts', { count: fresh.result.profile.scripts.length })}
					/>
				{/if}
				{#if warningTexts.length > 0}
					<Alert tone="attention" title={t('pi.result.warnings')}>
						<ul class="warnings">
							{#each warningTexts as text (text)}
								<li>{text}</li>
							{/each}
						</ul>
					</Alert>
				{/if}
			</SummaryPanel>
		{/if}
	{/snippet}

	{#if !canWrite}
		<Alert tone="info" title={t('pi.readonly')} />
	{:else}
		<Panel title={t('pi.prompt.title')} subtitle={t('pi.prompt.lead')}>
			<div class="stack">
				<Field label={t('pi.prompt.taskLabel')} help={t('pi.prompt.taskHelp')} for="import-task">
					<textarea
						id="import-task"
						class="rh-textarea"
						rows="3"
						placeholder={t('pi.prompt.taskPlaceholder')}
						bind:value={task}></textarea>
				</Field>
				{#if !canEditScripts}
					<p class="muted">{t('pi.prompt.noScriptsNote')}</p>
				{/if}
				<div class="row">
					<Button icon="copy" onclick={() => copy(prompt, t('pi.prompt.copied'))}>
						{t('pi.prompt.copy')}
					</Button>
					<Button variant="ghost" icon="eye" onclick={() => (promptOpen = true)}>
						{t('pi.prompt.show')}
					</Button>
				</div>
			</div>
		</Panel>

		<Panel title={t('pi.yaml.title')}>
			<div class="stack">
				<CodeEditor
					id={YAML_ID}
					language="yaml"
					label={t('pi.yaml.label')}
					help={t('pi.yaml.help')}
					error={emptyError && yaml.trim() === ''
						? t('pi.empty')
						: fileProblem
							? t(FILE_PROBLEMS[fileProblem])
							: undefined}
					bind:value={yaml}
				/>
				<input
					bind:this={fileInput}
					type="file"
					accept=".yaml,.yml"
					hidden
					data-testid="import-file"
					onchange={pickFile}
				/>
				<div class="row">
					<Button
						variant={fresh?.result ? 'secondary' : 'primary'}
						loading={checking}
						onclick={check}
					>
						{t('pi.check')}
					</Button>
					<Button icon="upload" onclick={() => fileInput?.click()}>{t('pi.file.select')}</Button>
					{#if fresh?.result}
						{@const profile = fresh.result.profile}
						<Button variant="primary" icon="arrow-right" onclick={() => onopen(profile)}>
							{t('pi.open')}
						</Button>
					{/if}
				</div>
				{#if fresh?.problem || fresh?.message}
					{@const problem = fresh.problem}
					<Alert tone="danger" title={problem ? messageOf(problem) : (fresh.message ?? '')}>
						{#if problem && (positionText(problem) || problem.field)}
							<p class="where">
								{[positionText(problem), problem.field].filter(Boolean).join(' · ')}
							</p>
						{/if}
						{#if hasMarkdownFence(fresh.text)}
							<p>{t('pi.error.fence')}</p>
						{/if}
						{#snippet actions()}
							{#if problem}
								<Button
									size="sm"
									icon="copy"
									onclick={() => copy(errorReport(problem), t('pi.error.copied'))}
								>
									{t('pi.error.copy')}
								</Button>
							{/if}
						{/snippet}
					</Alert>
				{:else if stale && !checking}
					<p class="muted">{t('pi.stale')}</p>
				{/if}
			</div>
		</Panel>
	{/if}
</RecordPage>

<SidePanel bind:open={promptOpen} title={t('pi.prompt.title')} subtitle={t('pi.prompt.lead')}>
	<pre class="prompt">{prompt}</pre>
	{#snippet footer()}
		<Button icon="copy" onclick={() => copy(prompt, t('pi.prompt.copied'))}>
			{t('pi.prompt.copy')}
		</Button>
	{/snippet}
</SidePanel>

<ConfirmDialog
	bind:open={replaceOpen}
	title={t('pi.file.replaceTitle')}
	message={t('pi.file.replaceBody', { name: pendingFile?.name ?? '' })}
	confirmLabel={t('pi.file.replace')}
	onConfirm={replaceText}
/>

<style>
	.stack {
		display: flex;
		flex-direction: column;
		gap: var(--rh-space-3);
	}

	.row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rh-space-2);
	}

	.muted {
		margin: 0;
		color: var(--rh-color-text-muted);
		font-size: var(--rh-font-size-sm);
	}

	.label {
		color: var(--rh-color-text-muted);
		font-size: var(--rh-font-size-sm);
	}

	.paths,
	.warnings {
		margin: 0;
		padding-left: var(--rh-space-4);
		font-size: var(--rh-font-size-sm);
	}

	.paths {
		font-family: var(--rh-font-mono);
		overflow-wrap: anywhere;
	}

	.broad {
		color: var(--rh-color-warning-text, var(--rh-color-text));
		font-weight: var(--rh-font-weight-semibold);
	}

	.where {
		margin: 0;
		font-family: var(--rh-font-mono);
		font-size: var(--rh-font-size-sm);
		overflow-wrap: anywhere;
	}

	.prompt {
		margin: 0;
		font-family: var(--rh-font-mono);
		font-size: var(--rh-font-size-sm);
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
</style>
