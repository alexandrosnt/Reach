<script lang="ts">
	import type { FileEntry, DetailColumn } from '#lib/state/explorer.svelte.js';
	import { formatModified } from '#lib/explorer/format.js';
	import { isDragPress } from '#lib/explorer/drag-out.js';
	import { isMac } from '#lib/platform.js';
	import { t } from '#lib/state/i18n.svelte.js';

	interface Props {
		entry: FileEntry;
		onclick: () => void;
		oncontextmenu?: (e: MouseEvent) => void;
		ondownload?: () => void;
		/** The row the open context menu is acting on. */
		active?: boolean;
		/** Pressing a row begins fetching it, so a drag has something to carry. */
		onpressstart?: () => void;
		/** Returns true if it handled the drag natively; false leaves it alone. */
		ondragout?: () => boolean;
		/** The Details view's columns, in order; none for the compact row. */
		columns?: readonly DetailColumn[];
	}

	let {
		entry,
		onclick,
		oncontextmenu,
		ondownload,
		active = false,
		onpressstart,
		ondragout,
		columns
	}: Props = $props();

	/** A symbolic link, as `ls -l` marks it. Its "size" is the length of the
	    path it points to, so it is not shown. */
	let isLink = $derived(entry.permissions?.startsWith('l') ?? false);

	let sizeText = $derived.by(() => {
		if (entry.isDirectory || isLink) return '';
		if (entry.size < 1024) return `${entry.size} B`;
		if (entry.size < 1024 * 1024) return `${(entry.size / 1024).toFixed(1)} KB`;
		if (entry.size < 1024 * 1024 * 1024) return `${(entry.size / (1024 * 1024)).toFixed(1)} MB`;
		return `${(entry.size / (1024 * 1024 * 1024)).toFixed(1)} GB`;
	});
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<!-- draggable so the browser raises dragstart; the drag itself is handed to
     the OS natively, because an HTML5 drag cannot deliver a file to the desktop. -->
<div
	class="file-node"
	class:details={!!columns}
	class:active
	class:downloadable={!entry.isDirectory && !!ondownload}
	draggable={!entry.isDirectory}
	onmousedown={(e) => { if (isDragPress(e, isMac())) onpressstart?.(); }}
	ondragstart={(e) => {
		// preventDefault stops the webview running its own drag alongside the
		// native one, which would show two drag images and drop nothing.
		if (ondragout?.()) e.preventDefault();
	}}
	onclick={onclick}
	oncontextmenu={oncontextmenu}
	role="button"
	tabindex="0"
	onkeydown={(e) => { if (e.key === 'Enter') onclick(); }}
>
	<span class="file-icon">
		{#if entry.isDirectory}
			<svg width="16" height="16" viewBox="0 0 24 24" fill="none">
				<path
					d="M3 7v10a2 2 0 002 2h14a2 2 0 002-2V9a2 2 0 00-2-2h-6l-2-2H5a2 2 0 00-2 2z"
					stroke="currentColor"
					stroke-width="1.5"
					stroke-linecap="round"
					stroke-linejoin="round"
				/>
			</svg>
		{:else if isLink}
			<svg width="16" height="16" viewBox="0 0 24 24" fill="none" aria-hidden="true">
				<path d="M10 13a5 5 0 007.07 0l3-3a5 5 0 00-7.07-7.07l-1.5 1.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
				<path d="M14 11a5 5 0 00-7.07 0l-3 3a5 5 0 007.07 7.07l1.5-1.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
			</svg>
		{:else}
			<svg width="16" height="16" viewBox="0 0 24 24" fill="none">
				<path
					d="M14 2H6a2 2 0 00-2 2v16a2 2 0 002 2h12a2 2 0 002-2V8l-6-6z"
					stroke="currentColor"
					stroke-width="1.5"
					stroke-linecap="round"
					stroke-linejoin="round"
				/>
				<polyline
					points="14 2 14 8 20 8"
					stroke="currentColor"
					stroke-width="1.5"
					stroke-linecap="round"
					stroke-linejoin="round"
				/>
			</svg>
		{/if}
	</span>

	<span class="file-name" title={columns ? entry.name : undefined}>{entry.name}</span>

	{#if columns}
		{#each columns as col (col)}
			{#if col === 'size'}
				<span class="cell num">{sizeText}</span>
			{:else if col === 'modified'}
				<span class="cell num">{formatModified(entry.modified)}</span>
			{:else if col === 'owner'}
				<span class="cell" title={entry.owner}>{entry.owner ?? ''}</span>
			{:else if col === 'group'}
				<span class="cell" title={entry.group}>{entry.group ?? ''}</span>
			{:else}
				<span class="cell mono">{entry.permissions ?? ''}</span>
			{/if}
		{/each}
	{:else if sizeText}
		<span class="file-size">{sizeText}</span>
	{/if}

	{#if entry.permissions && !columns}
		<span class="file-permissions">{entry.permissions}</span>
	{/if}

	{#if !entry.isDirectory && ondownload}
		<button class="download-btn" onmousedown={(e) => e.stopPropagation()} onclick={(e) => { e.stopPropagation(); ondownload?.(); }} type="button" title={t('explorer.download')} aria-label={t('explorer.download')}>
			<svg width="12" height="12" viewBox="0 0 24 24" fill="none">
				<path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
				<polyline points="7 10 12 15 17 10" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
				<line x1="12" y1="15" x2="12" y2="3" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
			</svg>
		</button>
	{/if}
</div>

<style>
	.file-node {
		position: relative;
		display: flex;
		align-items: center;
		gap: 8px;
		width: 100%;
		padding: 5px 8px;
		border: none;
		border-bottom: 1px solid var(--color-border);
		border-radius: 0;
		background: transparent;
		color: var(--color-text-primary);
		font-family: var(--font-sans);
		font-size: 0.75rem;
		cursor: pointer;
		text-align: left;
		transition: background-color var(--duration-default) var(--ease-default);
	}

	/* The row a context menu is open on. The menu can be tall enough to cover
	   its neighbours, so without this it is easy to lose track of which file
	   is about to be compressed or deleted. Stronger than hover, and it stays
	   put while the pointer moves over the menu. */
	.file-node.active {
		background-color: var(--color-bg-hover, rgba(255, 255, 255, 0.08));
		box-shadow: inset 2px 0 0 var(--color-accent, #3b82f6);
	}

	.file-node:hover {
		background-color: var(--color-surface-hover);
	}

	.file-node:active {
		background-color: var(--color-surface-active);
	}

	.file-icon {
		display: flex;
		align-items: center;
		flex-shrink: 0;
		color: var(--color-text-secondary);
	}

	.file-name {
		flex: 1;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		min-width: 0;
	}

	.file-size {
		flex-shrink: 0;
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
		font-variant-numeric: tabular-nums;
	}

	.file-permissions {
		flex-shrink: 0;
		font-size: 0.6875rem;
		font-family: var(--font-mono, monospace);
		color: var(--color-text-secondary);
		opacity: 0.7;
	}

	/* Laid over the row's end rather than in the row: hidden, it still took
	   its 22px, which made a file's row taller than a folder's and pushed its
	   permissions out of line with theirs. */
	.download-btn {
		position: absolute;
		top: 50%;
		right: 6px;
		transform: translateY(-50%);
		display: flex;
		align-items: center;
		justify-content: center;
		width: 22px;
		height: 22px;
		border: none;
		border-radius: 4px;
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		opacity: 0;
		transition: opacity 0.15s ease, background-color 0.15s ease, color 0.15s ease;
	}

	.file-node:hover .download-btn,
	.file-node:focus-within .download-btn,
	.file-node:focus-visible .download-btn {
		opacity: 1;
	}

	/* The button takes the permissions' place while it shows. */
	.file-node.downloadable:hover .file-permissions,
	.file-node.downloadable:focus-within .file-permissions,
	.file-node.downloadable:focus-visible .file-permissions {
		visibility: hidden;
	}

	.download-btn:hover {
		background: var(--color-surface-active);
		color: var(--color-accent, var(--color-accent));
	}

	/* Details view: one cell per column, laid out by the list's grid. */
	.file-node.details {
		display: grid;
		grid-template-columns: var(--detail-cols);
		min-width: var(--detail-min);
		column-gap: 12px;
	}

	/* The download button lies over the last cell while it shows. */
	.file-node.details.downloadable:hover .cell:last-of-type,
	.file-node.details.downloadable:focus-within .cell:last-of-type,
	.file-node.details.downloadable:focus-visible .cell:last-of-type {
		visibility: hidden;
	}

	.cell {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		min-width: 0;
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
	}

	.cell.num {
		font-variant-numeric: tabular-nums;
	}

	.cell.mono {
		font-family: var(--font-mono, monospace);
	}

	/* Compact layout: shorter rows, the same text. */
	:global(html.compact) .file-node {
		padding-top: 3px;
		padding-bottom: 3px;
	}
</style>
