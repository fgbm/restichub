<script lang="ts">
	import { page } from '$app/state';
	import type { ProfileImportDraft } from '#lib/api/index.ts';
	import ProfileEditor from '#lib/components/ProfileEditor.svelte';
	import ProfileImport from '#lib/components/ProfileImport.svelte';

	// The checked document belongs to the address that opened the import page.
	let imported = $state<{ search: string; profile: ProfileImportDraft } | null>(null);
	const search = $derived(page.url.search);
	const importing = $derived(page.url.searchParams.get('import') === '1');
	const draft = $derived(imported?.search === search ? imported.profile : null);
</script>

{#key search}
	{#if importing && !draft}
		<ProfileImport onopen={(profile) => (imported = { search, profile })} />
	{:else}
		<ProfileEditor copyFrom={page.url.searchParams.get('from')} imported={draft} />
	{/if}
{/key}
