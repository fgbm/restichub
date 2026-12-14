<script lang="ts">
	import type { Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { t } from '#lib/i18n/index.ts';
	import { settingsGroupsForRole } from '#lib/navigation.ts';
	import { getSession } from '#lib/stores/session.svelte.ts';
	import { DropdownMenu, Icon } from './ui/index.ts';
	import type { MenuItem } from './ui/index.ts';

	let { children }: { children: Snippet } = $props();

	const groups = $derived(settingsGroupsForRole(getSession()?.role ?? null));
	const pathname = $derived(page.url.pathname);

	const activeHref = $derived(
		groups
			.flatMap((group) => group.items)
			.map((item) => resolve(item.href))
			.find((href) => pathname.startsWith(href))
	);

	const activeGroup = $derived(
		groups.find((group) => group.items.some((item) => resolve(item.href) === activeHref))
	);
	const activeItem = $derived(activeGroup?.items.find((item) => resolve(item.href) === activeHref));

	const pickerItems = $derived<MenuItem[]>(
		groups.flatMap((group) =>
			group.items.map((item) => ({
				label: t(item.labelKey),
				icon: item.icon,
				group: group.labelKey,
				groupLabel: t(group.labelKey),
				checked: resolve(item.href) === activeHref,
				onSelect: () => void goto(resolve(item.href))
			}))
		)
	);

	// The page of a section is `page`; a page below it, for example a record, is `true`.
	function currentOf(href: string | undefined): 'page' | 'true' | undefined {
		if (!href || activeHref !== href) return undefined;
		return pathname === href ? 'page' : 'true';
	}
</script>

<div class="settings" class:settings--no-subnav={groups.length === 0}>
	{#if groups.length > 0}
		<nav class="subnav" aria-label={t('settings.sections')}>
			<div class="subnav__list">
				{#each groups as group (group.labelKey)}
					<div class="subnav__group">
						<p class="subnav__label">{t(group.labelKey)}</p>
						{#each group.items as item (item.href)}
							<a
								class="subnav__link"
								href={resolve(item.href)}
								aria-current={currentOf(resolve(item.href))}
							>
								<Icon name={item.icon} />
								{t(item.labelKey)}
							</a>
						{/each}
					</div>
				{/each}
			</div>
			<div class="subnav__picker">
				<DropdownMenu items={pickerItems}>
					{#if activeGroup && activeItem}
						<Icon name={activeItem.icon} />
						<span class="subnav__picker-group">{t(activeGroup.labelKey)} /</span>
						<span class="subnav__picker-item">{t(activeItem.labelKey)}</span>
					{:else}
						{t('settings.sections')}
					{/if}
					<Icon name="chevron-down" size="xs" />
				</DropdownMenu>
			</div>
		</nav>
	{/if}
	<div class="settings__content">
		{@render children()}
	</div>
</div>

<style>
	.settings {
		display: grid;
		grid-template-columns: 200px minmax(0, 1fr);
		gap: var(--rh-space-8);
		align-items: start;
	}

	/* A role without settings screens has no subnav, so the content gets the full width. */
	.settings--no-subnav {
		grid-template-columns: minmax(0, 1fr);
	}

	.subnav {
		position: sticky;
		top: calc(var(--rh-layout-topbar-height) + var(--rh-space-4));
	}

	.subnav__list {
		display: flex;
		flex-direction: column;
		gap: var(--rh-space-1);
	}

	.subnav__group + .subnav__group {
		margin-top: var(--rh-space-3);
	}

	.subnav__label {
		margin: 0;
		padding: var(--rh-space-2) var(--rh-space-2) var(--rh-space-1);
		color: var(--rh-color-text-subtle);
		font-size: var(--rh-font-size-xs);
		font-weight: var(--rh-font-weight-semibold);
	}

	.subnav__link {
		display: flex;
		align-items: center;
		gap: var(--rh-space-3);
		height: var(--rh-control-height);
		padding: 0 var(--rh-space-2);
		border-radius: var(--rh-radius-md);
		color: var(--rh-color-text-muted);
	}

	.subnav__link:hover {
		background-color: var(--rh-color-hover);
		color: var(--rh-color-text);
		text-decoration: none;
	}

	.subnav__link[aria-current] {
		background-color: var(--rh-color-hover);
		color: var(--rh-color-text);
		font-weight: var(--rh-font-weight-semibold);
	}

	.subnav__picker {
		display: none;
	}

	.subnav__picker :global(.rh-menu__trigger) {
		max-width: 100%;
		padding: 0 var(--rh-space-3);
		border-color: var(--rh-color-border);
		background-color: var(--rh-color-control-bg);
	}

	.subnav__picker :global(.rh-menu__trigger:hover),
	.subnav__picker :global(.rh-menu__trigger[data-state='open']) {
		border-color: var(--rh-color-border-strong);
		background-color: var(--rh-color-control-bg-hover);
	}

	.subnav__picker-group {
		color: var(--rh-color-text-muted);
		white-space: nowrap;
	}

	.subnav__picker-item {
		overflow: hidden;
		font-weight: var(--rh-font-weight-semibold);
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.settings__content {
		display: flex;
		flex-direction: column;
		min-width: 0;
		/* The column is the size that a screen inside it works with. A record page stacks its side
		   panel when this column is narrow, also in a wide window. */
		container: settings-column / inline-size;
	}

	/* A narrow window has no room for the subnav column, so one menu button above the heading
	   holds the sections with their groups. */
	@media (max-width: 900px) {
		.settings {
			grid-template-columns: minmax(0, 1fr);
			gap: var(--rh-space-5);
		}

		.subnav {
			position: static;
		}

		.subnav__list {
			display: none;
		}

		.subnav__picker {
			display: flex;
		}
	}
</style>
