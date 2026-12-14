<script lang="ts" generics="T">
	import { setContext, type Snippet } from 'svelte';
	import { fullTime } from '#lib/list-format.ts';
	import { t } from '#lib/i18n/index.ts';
	import { showSkeleton } from '#lib/skeleton.svelte.ts';
	import Button from './Button.svelte';
	import EmptyState from './EmptyState.svelte';
	import Icon from './Icon.svelte';
	import type { IconName } from './icons';
	import ListFooter from './ListFooter.svelte';
	import Popover from './Popover.svelte';
	import RowActions from './RowActions.svelte';
	import Skeleton from './Skeleton.svelte';
	import StatusPill from './StatusPill.svelte';
	import type {
		ListField,
		ListIcon,
		ListMeta,
		ListPill,
		ListTag,
		ListTone,
		MenuItem,
		RowAction,
		StatusTone
	} from './types';

	let {
		items = [],
		itemKey,
		label,
		icon,
		title,
		titleMono = false,
		titleLabel,
		href,
		onOpen,
		selected,
		pill,
		meta,
		aside,
		actions,
		moreLabel,
		groupBy,
		mode = 'client',
		page = $bindable(1),
		pageSize = $bindable(25),
		pageSizes = [10, 25, 50, 100],
		paginated = true,
		total,
		totalCapped = false,
		onPageChange,
		onPageSizeChange,
		loading = false,
		error = null,
		filtered = false,
		onReset,
		emptyTitle,
		emptyDescription,
		emptyIcon,
		emptyActions,
		flush = false,
		toolbar
	}: {
		items?: T[];
		itemKey: (item: T) => string;
		/** The accessible name of the list. */
		label: string;
		icon: (item: T) => ListIcon;
		title: (item: T) => string;
		titleMono?: boolean;
		/** The accessible name of the title, when the visible title is too terse. */
		titleLabel?: (item: T) => string;
		/** The resolved address of the record page. The title is the only link of the item. */
		href?: (item: T) => string | undefined;
		/** For an entity without a record page: the title opens a side panel. */
		onOpen?: (item: T) => void;
		/** Marks the item that the person opened last. */
		selected?: (item: T) => boolean;
		/** Only an unusual state has a pill. */
		pill?: (item: T) => ListPill | null;
		/** The fields of line 2 in the order of priority. A narrow list shows the first two. */
		meta?: (item: T) => ListMeta[];
		/** A number in a right-aligned column, such as a duration or a size. */
		aside?: (item: T) => string;
		/** One or two actions show as icon buttons, three or more as one "…" menu. */
		actions?: (item: T) => RowAction[];
		moreLabel?: (item: T) => string;
		/** The heading of the group of the item, for example the day. Sort the items by it. */
		groupBy?: (item: T) => string;
		/** `server`: the items are one page that the server filtered, sorted and cut. */
		mode?: 'client' | 'server';
		page?: number;
		pageSize?: number;
		pageSizes?: number[];
		/** Client mode only. Set to `false` to show all items, for example in a short preview. */
		paginated?: boolean;
		/** Server mode: the number of items that match the filters on all pages. */
		total?: number;
		totalCapped?: boolean;
		onPageChange?: (page: number) => void;
		onPageSizeChange?: (pageSize: number) => void;
		loading?: boolean;
		error?: string | null;
		/** A filter applies: an empty list means "no matches", not "no records yet". */
		filtered?: boolean;
		onReset?: () => void;
		emptyTitle?: string;
		emptyDescription?: string;
		emptyIcon?: IconName;
		/** The primary action of the first-run empty state. */
		emptyActions?: Snippet;
		/** For a list inside a panel body: no outer border. */
		flush?: boolean;
		/** The filter bar above the list. */
		toolbar?: Snippet;
	} = $props();

	// The filter bar draws the list header when it is inside a list view.
	setContext('rh-list-view', true);

	const server = $derived(mode === 'server');
	const totalItems = $derived(server ? (total ?? items.length) : items.length);
	const pageCount = $derived(Math.max(1, Math.ceil(totalItems / pageSize)));
	const skeleton = showSkeleton(() => loading);
	const currentPage = $derived(Math.min(Math.max(page, 1), pageCount));
	const shown = $derived(
		server || !paginated ? items : items.slice((currentPage - 1) * pageSize, currentPage * pageSize)
	);

	interface Row {
		key: string;
		item: T;
		group: string | null;
	}

	const rows = $derived.by<Row[]>(() => {
		let previous: string | null = null;
		return shown.map((item) => {
			const group = groupBy ? groupBy(item) : null;
			const heading = group !== null && group !== previous ? group : null;
			previous = group;
			return { key: itemKey(item), item, group: heading };
		});
	});

	const SEPARATOR = ' · ';

	// Line 2 keeps two chips of a tag set; the rest fold into one chip. A caller puts the chip that
	// must stay first, because a cut line drops the end of the line (ui-principles 2.2).
	const TAG_CHIPS = 2;

	const PILL_TONES: Record<ListTone, StatusTone> = {
		danger: 'failed',
		warning: 'warning',
		running: 'running',
		success: 'success',
		neutral: 'neutral'
	};

	function fieldsOf(item: T): ListField[] {
		return (meta?.(item) ?? [])
			.filter((field): field is ListField | string => Boolean(field))
			.map((field) => (typeof field === 'string' ? { text: field } : field))
			.filter((field) => Boolean(field.text) || Boolean(field.tags?.length));
	}

	function menuItems(item: T): MenuItem[] {
		return (actions?.(item) ?? [])
			.filter((action) => !action.hidden)
			.map((action) => ({
				label: action.label,
				hint: action.hint,
				icon: action.icon,
				onSelect: action.onSelect,
				disabled: action.disabled,
				tone: action.danger ? 'danger' : 'default'
			}));
	}

	// A click on a control of the item belongs to that control.
	const CONTROLS = 'a, button, input, select, textarea, label, summary, [role="button"]';

	// The item delegates to its title, so the title stays the only link (ui-principles 2.3). The
	// click that ends a text selection does not open the record.
	function openFromItem(event: MouseEvent): void {
		if (!(event.target instanceof Element) || event.target.closest(CONTROLS)) return;
		if (window.getSelection()?.toString()) return;
		const item = event.currentTarget as HTMLElement;
		const title = item.querySelector('.item__title');
		const newTab = event.button === 1 || event.ctrlKey || event.metaKey || event.shiftKey;
		if (title instanceof HTMLAnchorElement && newTab) {
			window.open(title.href, '_blank', 'noopener');
		} else if (event.button === 0 && title instanceof HTMLElement) {
			title.click();
		}
	}

	// Without this, a middle click on the item starts the autoscroll of the browser.
	function holdMiddleButton(event: MouseEvent): void {
		if (event.button !== 1 || !(event.target instanceof Element)) return;
		if (!event.target.closest(CONTROLS)) event.preventDefault();
	}

	function goTo(next: number): void {
		page = next;
		onPageChange?.(next);
	}

	function setPageSize(next: number): void {
		pageSize = next;
		page = 1;
		onPageSizeChange?.(next);
	}
</script>

{#snippet tagChip(tag: ListTag)}
	{#if tag.href}
		<!-- eslint-disable svelte/no-navigation-without-resolve -- href is a resolved path -->
		<a
			class="item__tag"
			class:item__tag--running={tag.tone === 'running'}
			href={tag.href}
			title={tag.title}
			aria-label={tag.title ?? tag.label}>{tag.label}</a
		>
		<!-- eslint-enable svelte/no-navigation-without-resolve -->
	{:else}
		<span class="item__tag" class:item__tag--running={tag.tone === 'running'}>{tag.label}</span>
	{/if}
{/snippet}

<div class="list-view" class:list-view--flush={flush}>
	{@render toolbar?.()}

	{#if !loading || skeleton()}
		<div class="list-view__box" class:list-view__box--toolbar={Boolean(toolbar)}>
			{#if loading}
				<ul class="list" aria-label={t('table.loading')} aria-busy="true">
					{#each Array(Math.min(pageSize, 8)) as _, index (index)}
						<li class="item item--skeleton">
							<span class="item__lead"><Skeleton variant="avatar" /></span>
							<span class="item__body">
								<Skeleton />
								<Skeleton />
							</span>
						</li>
					{/each}
				</ul>
			{:else if error}
				<p class="list-view__error" role="alert">{error}</p>
			{:else if items.length === 0 && filtered}
				<EmptyState
					icon="search"
					title={t('list.noMatches')}
					description={t('list.noMatchesDescription')}
				>
					{#if onReset}
						<Button onclick={onReset}>{t('list.resetFilters')}</Button>
					{/if}
				</EmptyState>
			{:else if items.length === 0}
				<EmptyState
					icon={emptyIcon}
					title={emptyTitle ?? t('table.empty.title')}
					description={emptyDescription}
				>
					{#if emptyActions}{@render emptyActions()}{/if}
				</EmptyState>
			{:else}
				<ul class="list" aria-label={label}>
					{#each rows as row (row.key)}
						{@const item = row.item}
						{@const lead = icon(item)}
						{@const state = pill?.(item) ?? null}
						{@const fields = fieldsOf(item)}
						{@const number = aside?.(item) ?? ''}
						{@const name = title(item)}
						{@const link = href?.(item)}
						{@const current = selected?.(item) ?? false}
						{@const opens = Boolean(link) || Boolean(onOpen)}
						{#if row.group !== null}
							<li class="group">{row.group}</li>
						{/if}
						<!-- The keyboard opens the record with the title link; the item only widens the
						     target of the pointer. -->
						<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
						<li
							class="item"
							class:item--aside={Boolean(aside)}
							class:item--single={fields.length === 0 && !number}
							class:item--selected={current}
							class:item--opens={opens}
							onclick={opens ? openFromItem : undefined}
							onauxclick={opens ? openFromItem : undefined}
							onmousedown={opens ? holdMiddleButton : undefined}
						>
							<span
								class="item__lead"
								class:tone--danger={lead.tone === 'danger'}
								class:tone--warning={lead.tone === 'warning'}
								class:tone--running={lead.tone === 'running'}
								class:tone--success={lead.tone === 'success'}
								title={lead.label}
							>
								<Icon name={lead.name} spin={lead.spin} label={state ? undefined : lead.label} />
							</span>
							<span class="item__body">
								<span class="item__line">
									{#if link}
										<!-- eslint-disable svelte/no-navigation-without-resolve -- href returns a resolved path -->
										<a
											class="item__title"
											class:item__title--mono={titleMono}
											href={link}
											title={name}
											aria-current={current ? 'true' : undefined}
											aria-label={titleLabel?.(item)}>{name}</a
										>
										<!-- eslint-enable svelte/no-navigation-without-resolve -->
									{:else if onOpen}
										<button
											type="button"
											class="item__title"
											class:item__title--mono={titleMono}
											title={name}
											aria-label={titleLabel?.(item)}
											onclick={() => onOpen?.(item)}>{name}</button
										>
									{:else}
										<span
											class="item__title item__title--text"
											class:item__title--mono={titleMono}
											title={name}>{name}</span
										>
									{/if}
									{#if state}
										<StatusPill tone={PILL_TONES[state.tone]} title={state.full}>
											{state.label}
										</StatusPill>
									{/if}
								</span>
								{#if fields.length > 0 || number}
									<span class="item__meta">
										{#each fields as field, index (index)}
											{@const tags = Boolean(field.tags?.length)}
											<span
												class="item__field"
												class:item__field--extra={index >= 2}
												class:item__field--tags={tags}
												class:item__field--text={!tags}
											>
												{#if index > 0}<span class="item__sep" aria-hidden="true">{SEPARATOR}</span
													>{/if}
												{#if field.time}
													<time
														class="item__text"
														datetime={field.time}
														title={field.title ?? fullTime(field.time)}>{field.text}</time
													>
												{:else if field.icon}
													<span
														class="item__chip"
														class:item__chip--warning={field.tone === 'warning'}
														title={field.title}
													>
														<Icon name={field.icon} size="xs" />
														{field.text}
													</span>
												{:else if field.tags?.length}
													<span class="item__tags">
														{#each field.tags.slice(0, TAG_CHIPS) as tag, tagIndex (tagIndex)}
															{@render tagChip(tag)}
														{/each}
														{#if field.tags.length > TAG_CHIPS}
															{@const count = field.tags.length}
															<Popover label={t('list.allTags', { count })}>
																{#snippet trigger()}
																	<span class="item__tag" title={t('list.moreTags', { count })}
																		>+{count - TAG_CHIPS}</span
																	>
																{/snippet}
																<span class="item__tags item__tags--all">
																	{#each field.tags as tag, tagIndex (tagIndex)}
																		{@render tagChip(tag)}
																	{/each}
																</span>
															</Popover>
														{/if}
													</span>
												{:else}
													<span class="item__text" class:item__mono={field.mono} title={field.title}
														>{field.text}</span
													>
												{/if}
											</span>
										{/each}
										{#if number}
											<span class="item__field item__field--aside">
												{#if fields.length > 0}<span class="item__sep" aria-hidden="true"
														>{SEPARATOR}</span
													>{/if}
												<span class="item__number">{number}</span>
											</span>
										{/if}
									</span>
								{/if}
							</span>
							{#if aside}
								<span class="item__aside" aria-hidden="true">{number}</span>
							{/if}
							<span class="item__actions">
								{#if actions}
									<RowActions
										variant="ghost"
										items={menuItems(item)}
										moreLabel={moreLabel?.(item) ?? t('table.moreActions')}
									/>
								{/if}
							</span>
						</li>
					{/each}
				</ul>
			{/if}

			{#if (server || paginated) && !loading && !error && totalItems > 0}
				<ListFooter
					page={currentPage}
					{pageCount}
					{pageSize}
					{pageSizes}
					total={totalItems}
					{totalCapped}
					sizes={!server || Boolean(onPageSizeChange)}
					onPage={goTo}
					onPageSize={setPageSize}
				/>
			{/if}
		</div>
	{/if}
</div>

<style>
	.list-view {
		container: list-view / inline-size;
		min-width: 0;
	}

	.list-view__box {
		border: var(--rh-border-width) solid var(--rh-color-border);
		border-radius: var(--rh-radius-md);
		background-color: var(--rh-color-canvas);
		overflow: hidden;
	}

	.list-view__box--toolbar {
		border-top-left-radius: 0;
		border-top-right-radius: 0;
	}

	.list-view--flush .list-view__box {
		border: 0;
		border-radius: 0;
	}

	.list {
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.item {
		display: grid;
		grid-template-columns: 24px minmax(0, 1fr) auto;
		align-items: center;
		column-gap: var(--rh-space-2);
		min-height: 56px;
		padding: var(--rh-space-2) var(--rh-space-2) var(--rh-space-2) var(--rh-space-3);
		border-top: var(--rh-border-width) solid var(--rh-color-border-muted);
	}

	.item--aside {
		grid-template-columns: 24px minmax(0, 1fr) auto auto;
	}

	.list > :first-child {
		border-top: 0;
	}

	.item:hover {
		background-color: var(--rh-color-hover);
	}

	.item__lead {
		display: grid;
		place-items: center;
		align-self: start;
		height: 20px;
		color: var(--rh-color-text-subtle);
	}

	.item.item--selected {
		background-color: var(--rh-color-selected);
	}

	.item--single .item__lead {
		align-self: center;
	}

	.tone--danger {
		color: var(--rh-color-danger);
	}

	.tone--warning {
		color: var(--rh-color-warning);
	}

	.tone--running {
		color: var(--rh-color-running);
	}

	.tone--success {
		color: var(--rh-color-success);
	}

	.item__body {
		display: grid;
		gap: 2px;
		min-width: 0;
	}

	.item__line {
		display: flex;
		align-items: center;
		gap: var(--rh-space-2);
		min-width: 0;
		line-height: 20px;
	}

	.item__title {
		min-width: 0;
		overflow: hidden;
		padding: 0;
		border: 0;
		background: none;
		color: var(--rh-color-text);
		font: inherit;
		font-weight: var(--rh-font-weight-semibold);
		text-align: left;
		text-decoration: none;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.item--opens {
		cursor: pointer;
	}

	a.item__title:hover,
	button.item__title:hover,
	.item--opens:hover .item__title {
		color: var(--rh-color-link);
		text-decoration: underline;
		cursor: pointer;
	}

	.item__title:focus-visible {
		outline: 2px solid var(--rh-color-focus);
		outline-offset: 2px;
		border-radius: var(--rh-radius-sm);
	}

	.item__title--mono {
		font-family: var(--rh-font-mono);
		font-size: var(--rh-font-size-sm);
	}

	/*
	 * Line 2 is one row: a text field gives way with an ellipsis, and the chips of a tag set keep
	 * their place so that the "+N" chip stays reachable (ui-principles 2.2).
	 */
	.item__meta {
		display: flex;
		align-items: center;
		min-width: 0;
		overflow: hidden;
		color: var(--rh-color-text-muted);
		font-size: var(--rh-font-size-sm);
		line-height: 18px;
		white-space: nowrap;
	}

	.item__field {
		display: flex;
		align-items: center;
		min-width: 0;
	}

	.item__field--text {
		overflow: hidden;
	}

	.item__field--text > .item__text {
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.item__field--tags,
	.item__field--aside {
		flex: none;
	}

	.item__sep {
		flex: none;
		/* A flex item drops the spaces of the separator text; "pre" keeps them. */
		white-space: pre;
		color: var(--rh-color-text-subtle);
	}

	.item__mono {
		font-family: var(--rh-font-mono);
		font-size: 0.92em;
	}

	/* A neutral chip: it does not compete with the status pill of the item (ui-principles 2.7). */
	.item__chip {
		display: inline-flex;
		align-items: center;
		gap: 3px;
		height: 16px;
		padding: 0 var(--rh-space-1);
		border: var(--rh-border-width) solid var(--rh-color-neutral-border);
		border-radius: var(--rh-radius-pill);
		background-color: var(--rh-color-neutral-bg);
		color: var(--rh-color-neutral-text);
		font-size: var(--rh-font-size-xs);
		font-weight: var(--rh-font-weight-semibold);
		line-height: 16px;
		vertical-align: middle;
	}

	.item__chip--warning {
		border-color: var(--rh-color-warning-subtle-border);
		background-color: var(--rh-color-warning-subtle);
		color: var(--rh-color-warning-subtle-text);
	}

	.item__meta time,
	.item__number {
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
	}

	.item__tags {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		vertical-align: middle;
	}

	/* The popover holds the whole set, so it wraps instead of one long line. */
	.item__tags--all {
		display: flex;
		flex-wrap: wrap;
	}

	.item__tag {
		display: inline-flex;
		align-items: center;
		height: 18px;
		padding: 0 var(--rh-space-1);
		border: var(--rh-border-width) solid var(--rh-color-neutral-border);
		border-radius: var(--rh-radius-pill);
		background-color: var(--rh-color-neutral-bg);
		color: var(--rh-color-neutral-text);
		font-size: var(--rh-font-size-xs);
		/* The border belongs to the 18 px of the chip, so the text holds the 16 px inside it. */
		line-height: 16px;
		text-decoration: none;
		white-space: nowrap;
	}

	.item__tag--running {
		border-color: var(--rh-color-running-subtle-border);
		background-color: var(--rh-color-running-subtle);
		color: var(--rh-color-running-subtle-text);
	}

	a.item__tag:hover {
		text-decoration: underline;
	}

	a.item__tag:focus-visible {
		outline: 2px solid var(--rh-color-focus);
		outline-offset: 1px;
	}

	/*
	 * The trigger of the popover is the "+N" chip, so the ring goes on the button, and not on the
	 * browser default box of the trigger.
	 */
	.item__tags :global(.rh-popover__trigger:focus-visible) {
		border-radius: var(--rh-radius-pill);
		outline: 2px solid var(--rh-color-focus);
		outline-offset: 1px;
	}

	.item__field--aside {
		display: none;
	}

	.item__aside {
		width: 96px;
		color: var(--rh-color-text-muted);
		font-size: var(--rh-font-size-sm);
		font-variant-numeric: tabular-nums;
		text-align: right;
		white-space: nowrap;
	}

	.item__actions {
		display: flex;
		justify-content: flex-end;
		gap: 2px;
		min-width: 28px;
	}

	.group {
		position: sticky;
		top: 0;
		padding: 6px var(--rh-space-3);
		border-top: var(--rh-border-width) solid var(--rh-color-border-muted);
		background-color: var(--rh-color-canvas-subtle);
		color: var(--rh-color-text-muted);
		font-size: var(--rh-font-size-xs);
		font-weight: var(--rh-font-weight-semibold);
	}

	.item--skeleton .item__body {
		gap: var(--rh-space-2);
	}

	.item--skeleton .item__body :global(.skeleton:last-child) {
		width: 60%;
	}

	.list-view__error {
		margin: 0;
		padding: var(--rh-space-6) var(--rh-space-4);
		color: var(--rh-color-danger);
		text-align: center;
	}

	/* A narrow list keeps the first two fields of line 2; the number moves to its end. */
	@container list-view (max-width: 560px) {
		.item {
			padding: var(--rh-space-2) var(--rh-space-1) var(--rh-space-2) var(--rh-space-2);
			column-gap: 6px;
		}

		.item--aside {
			grid-template-columns: 24px minmax(0, 1fr) auto;
		}

		.item__field--extra,
		.item__aside {
			display: none;
		}

		/*
		 * The tag field is field 3, but its first chip is the chip of the profile, and that chip
		 * stays on a narrow screen (ui-principles 2.2).
		 */
		.item__field--tags {
			display: flex;
		}

		.item__field--tags .item__tag:not(.item__tag--running, :first-child),
		.item__field--tags :global(.rh-popover__trigger) {
			display: none;
		}

		.item__field--aside {
			display: flex;
		}
	}
</style>
