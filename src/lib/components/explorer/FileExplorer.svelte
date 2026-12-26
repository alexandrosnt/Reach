<script lang="ts">
	function autoFocus(node: HTMLElement) { node.focus(); }

	import { t } from '#lib/state/i18n.svelte.js';
	import { ask } from '#lib/state/ask.svelte.js';
	import { getCurrentPath, getEntries, setCurrentPath, setEntries, getFollowPath, toggleFollowPath, linesEntered } from '#lib/state/explorer.svelte.js';
	import { getView, toggleDetailsView, toggleColumn, sortBy, compareEntries, DETAIL_COLUMNS, type DetailColumn, type SortKey } from '#lib/state/explorer.svelte.js';
	import DbMenu, { type MenuItem } from '#lib/components/db/DbMenu.svelte';
	import { sftpTerminalCwd } from '#lib/ipc/sftp.js';
	import { sftpListDir, sftpUpload, sftpDownload, sftpDelete, sftpRename, sftpMkdir, sftpTouch, sftpReadFile } from '#lib/ipc/sftp.js';
	import { sshSend } from '#lib/ipc/ssh.js';
	import {
		archiveTools,
		archiveCreate,
		archiveExtract,
		archiveCancel,
		creatableFormats,
		isExtractable,
		FORMAT_EXTENSION,
		type ArchiveTools,
		type ArchiveFormat
	} from '#lib/ipc/archive.js';
	import { createProgressCounter, percentOf } from '#lib/explorer/archive-progress.js';
	import {
		cacheKey,
		dropName,
		safeLocalName,
		dragAction,
		isDraggable,
		showsProgress
	} from '#lib/explorer/drag-out.js';
	import { startDrag } from '@crabnebula/tauri-plugin-drag';
	import { dragoutStart } from '#lib/ipc/dragout.js';
	import { isWindows } from '#lib/platform.js';
	import { tempDir, join } from '@tauri-apps/api/path';
	import { invoke } from '@tauri-apps/api/core';
	import { openEditor } from '#lib/state/editor.svelte.js';
	import { addToast } from '#lib/state/toasts.svelte.js';
	import { positionMenu } from '#lib/utils/positionMenu.js';
	import ContextMenuBackdrop from '#lib/components/shared/ContextMenuBackdrop.svelte';
	import { fadeAway, MENU_EXIT_MS } from '#lib/motion.js';
	import FileNode from './FileNode.svelte';
	import type { FileEntry } from '#lib/state/explorer.svelte.js';
	import { listen, type UnlistenFn } from '@tauri-apps/api/event';
	import { getCurrentWebview } from '@tauri-apps/api/webview';
	import { save } from '@tauri-apps/plugin-dialog';
	import { onMount } from 'svelte';
	import {
		addTransfer,
		updateTransferProgress,
		completeTransfer,
		failTransfer,
		getTransfers,
		removeTransfer,
		type Transfer
	} from '#lib/state/transfers.svelte.js';
	import { runTransfer } from '#lib/explorer/run-transfer.js';

	interface Props {
		connectionId?: string;
	}

	let { connectionId }: Props = $props();

	let loading = $state(false);
	let error = $state<string | undefined>();
	let prevConnectionId = $state<string | undefined>();
	let dragging = $state(false);
	let uploading = $state(false);

	// Context menu state — entry is undefined for background (empty space) clicks
	let contextMenu = $state<{ x: number; y: number; entry?: FileEntry } | undefined>();
	let renaming = $state<{ entry: FileEntry; newName: string } | undefined>();
	let explorerEl: HTMLDivElement | undefined = $state();

	let currentPath = $derived(connectionId ? getCurrentPath(connectionId) : '/');
	let entries = $derived(connectionId ? getEntries(connectionId) : []);
	// Only this connection's: another tab's, or one from before a reconnect,
	// is not this explorer's to show.
	let activeTransfers = $derived(
		getTransfers().filter(
			(t: Transfer) =>
				(t.status === 'uploading' || t.status === 'downloading' || t.status === 'archiving') &&
				(t.connectionId === undefined || t.connectionId === connectionId)
		)
	);

	let pathSegments = $derived.by(() => {
		const parts = currentPath.split('/').filter(Boolean);
		return [
			{ name: '/', path: '/' },
			...parts.map((part: string, i: number) => ({
				name: part,
				path: '/' + parts.slice(0, i + 1).join('/')
			}))
		];
	});

	let fileSearch = $state('');

	let sortedEntries = $derived.by(() => {
		let filtered = entries;
		const q = fileSearch.trim().toLowerCase();
		if (q) {
			filtered = entries.filter((e: FileEntry) => e.name.toLowerCase().includes(q));
		}
		const key = view.details ? view.sort : 'name';
		const desc = view.details && view.desc;
		return [...filtered].sort((a: FileEntry, b: FileEntry) => compareEntries(a, b, key, desc));
	});

	// The Details view (MobaXterm-style columns). Narrower than its columns,
	// the list scrolls sideways, as on a phone.
	let view = $derived(getView());
	const COLUMN_WIDTH: Record<DetailColumn, number> = { size: 64, modified: 112, owner: 72, group: 72, access: 84 };
	const COLUMN_LABEL: Record<SortKey, string> = {
		name: 'explorer.col_name',
		size: 'explorer.col_size',
		modified: 'explorer.col_modified',
		owner: 'explorer.col_owner',
		group: 'explorer.col_group',
		access: 'explorer.col_access'
	};
	let columns = $derived(view.details ? DETAIL_COLUMNS.filter((c) => !view.hidden.includes(c)) : undefined);
	let detailStyle = $derived.by(() => {
		if (!columns) return undefined;
		const widths = columns.map((c) => COLUMN_WIDTH[c]);
		const min = 16 + 16 + 140 + widths.reduce((a, w) => a + w + 12, 12);
		return `--detail-cols: 16px minmax(140px, 1fr) ${widths.map((w) => w + 'px').join(' ')}; --detail-min: ${min}px`;
	});
	let columnMenu = $state<{ x: number; y: number } | undefined>();
	function columnMenuItems(): MenuItem[] {
		return DETAIL_COLUMNS.map((c) => ({
			label: t(COLUMN_LABEL[c]),
			checked: !view.hidden.includes(c),
			action: () => toggleColumn(c)
		}));
	}
	function ariaSort(key: SortKey): 'ascending' | 'descending' | 'none' {
		return view.sort === key ? (view.desc ? 'descending' : 'ascending') : 'none';
	}

	function cdToFolder(entry: FileEntry): void {
		if (!connectionId || !entry.isDirectory) return;
		const cmd = `cd ${entry.path}\n`;
		sshSend(connectionId, Array.from(new TextEncoder().encode(cmd)));
		addToast(t('explorer.cd_sent', { path: entry.path }), 'success');
	}

	function openContextMenu(e: MouseEvent, entry: FileEntry): void {
		e.preventDefault();
		e.stopPropagation();
		contextMenu = { x: e.clientX, y: e.clientY, entry };
		archiveOpen = false;
		void ensureTools();
	}

	function openBackgroundContextMenu(e: MouseEvent): void {
		e.preventDefault();
		contextMenu = { x: e.clientX, y: e.clientY };
	}

	function closeContextMenu(): void {
		contextMenu = undefined;
		archiveOpen = false;
	}

	// What the connected machine can compress with. Asked once per connection
	// and remembered, so opening a context menu never waits on a round trip.
	let tools: ArchiveTools = $state({ present: [] });
	let toolsFor: string | undefined;
	/** Whether the Archive group in the context menu is expanded. */
	let archiveOpen = $state(false);
	let archiveBusy = $state(false);

	// --- Dragging a file out to the desktop -------------------------------
	//
	// The operating system never says where a drag was dropped, so the file
	// has to exist locally before the gesture begins and the OS copies it from
	// there. Pressing a row starts that download for a small file, which is
	// usually ready by the time the pointer has moved far enough to be a drag.
	// A large one waits for the drag itself. See
	// #lib/explorer/drag-out for why it cannot work any other way.
	type DragEntry = { state: 'fetching' | 'ready' | 'failed'; localPath?: string };
	const dragCache = new Map<string, DragEntry>();

	function handlePressStart(entry: FileEntry): void {
		// A press may be no more than a click, so it never starts a download
		// big enough to show up in the transfer panel.
		if (!showsProgress(entry.size)) void prepareForDrag(entry);
	}

	async function prepareForDrag(entry: FileEntry): Promise<void> {
		// On Windows nothing is fetched to drag: the drop target pulls the
		// bytes after the drop. Pressing a row must therefore cost nothing.
		if (isWindows()) return;
		if (!connectionId || !isDraggable(entry)) return;
		const conn = connectionId;
		const key = cacheKey(conn, entry.path);
		if (dragCache.has(key)) return;
		void previewIcon().catch(() => {});

		dragCache.set(key, { state: 'fetching' });

		// Anything big enough to be worth waiting for gets a row in the
		// transfer panel, with real byte progress and a cancel, rather than
		// the window appearing to do nothing for a minute.
		const visible = showsProgress(entry.size);

		try {
			const base = await tempDir();
			// Its own folder, because the copy must keep the file's real name
			// and two remote files can share one.
			const localPath = await join(base, 'reach-drag', key, safeLocalName(entry.name));
			const done = await runTransfer({
				kind: 'downloading',
				connectionId: conn,
				filename: entry.name,
				totalBytes: entry.size,
				visible,
				start: (id) => sftpDownload(conn, entry.path, localPath, id),
				// Giving up on the fetch gives up on the drag too, so a
				// half-written file is never left looking ready.
				onCancel: () => dragCache.delete(key)
			});
			if (!done) return;
			dragCache.set(key, { state: 'ready', localPath });
			if (visible) addToast(t('explorer.drag_ready', { name: entry.name }), 'success');
		} catch (err) {
			// Left as failed rather than deleted, so a broken file is not
			// re-fetched on every press.
			dragCache.set(key, { state: 'failed' });
			if (visible) addToast(errorText(err), 'error');
		}
	}

	// The plugin wants a preview image as a path on disk. Fetched once and
	// kept, since it never changes.
	let dragIcon: string | undefined;
	async function previewIcon(): Promise<string> {
		if (!dragIcon) dragIcon = await invoke<string>('drag_preview_icon');
		return dragIcon;
	}

	/** Returns true when the native drag took over from the webview's own. */
	function beginDragOut(entry: FileEntry): boolean {
		if (!connectionId) return false;

		// Windows can be handed a promise: the file is described now and its
		// contents are asked for only if the drop happens, so a drag costs
		// nothing and a cancelled one costs nothing either. There is no size
		// limit because nothing is being fetched here, and no folder support
		// because a directory is not one stream of bytes.
		if (isWindows()) {
			if (entry.isDirectory) return false;
			void dragoutStart(connectionId, [
				{ name: dropName(entry.name), path: entry.path, size: entry.size }
			]).catch((err) => addToast(String(err), 'error'));
			return true;
		}

		const key = cacheKey(connectionId, entry.path);
		const cached = dragCache.get(key);
		const action = dragAction(cached?.state ?? 'idle', entry);

		if (action === 'too-large') {
			addToast(t('explorer.drag_too_large'), 'info');
			return true;
		}
		if (action === 'not-a-file') return false;
		if (action !== 'start' || !cached?.localPath) {
			// Not here yet. Saying so beats a gesture that silently does
			// nothing, and the next attempt will work.
			void prepareForDrag(entry);
			addToast(t('explorer.drag_preparing', { name: entry.name }), 'info');
			return true;
		}

		const localPath = cached.localPath;
		void previewIcon()
			.then((icon) => startDrag({ item: [localPath], icon }))
			.catch((err) => addToast(String(err), 'error'));
		return true;
	}

	async function ensureTools(): Promise<void> {
		if (!connectionId || toolsFor === connectionId) return;
		try {
			tools = await archiveTools(connectionId);
			toolsFor = connectionId;
		} catch {
			// An older machine, or one we cannot run commands on. The menu
			// simply offers nothing rather than showing a broken item.
			tools = { present: [] };
			toolsFor = connectionId;
		}
	}

	/**
	 * Run an archive operation with a progress bar in the transfer panel.
	 *
	 * The backend reports the file count up front, then streams the tool's
	 * output; each file it names moves the bar. A tool that reports nothing
	 * leaves the bar indeterminate rather than inventing a number, which is
	 * why the counter is built from the tool name the backend sends back.
	 */
	async function runArchive(
		label: string,
		start: (operationId: string) => Promise<{ tool: string; produced: string }>,
		messageKey: string,
		producesDirectory: boolean
	): Promise<void> {
		if (archiveBusy || !connectionId) return;
		const conn = connectionId;
		archiveBusy = true;
		closeContextMenu();

		const operationId = `archive-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
		const dir = getCurrentPath(conn);
		// The name the backend settled on, which is what cancelling removes.
		// Until the first progress event it is the one we asked for.
		let produced = label;
		let cancelled = false;

		const cancel = () => {
			if (cancelled) return;
			cancelled = true;
			void archiveCancel(conn, operationId, dir, produced, producesDirectory)
				.then(() => addToast(t('explorer.archive_cancelled', { name: produced }), 'info'))
				.catch((err) => addToast(String(err), 'error'));
		};

		addTransfer(operationId, label, 0, 'archiving', cancel, conn);

		let counter: ReturnType<typeof createProgressCounter> | undefined;
		let total = 0;
		let unlistenTotal: UnlistenFn | undefined;
		let unlistenOutput: UnlistenFn | undefined;

		try {
			unlistenTotal = await listen<{
				total: number;
				tool: string;
				measurable: boolean;
				produced?: string;
			}>(
				`archive-total-${operationId}`,
				(event) => {
					// A tool whose output cannot be unbuffered would report
					// nothing and then everything at the end, so it shows no
					// number at all rather than one stuck at zero that jumps.
					if (event.payload.produced) produced = event.payload.produced;
					if (!event.payload.measurable) return;
					total = event.payload.total;
					counter = createProgressCounter(event.payload.tool);
					updateTransferProgress(operationId, 0, total, 0);
				}
			);
			unlistenOutput = await listen<{ data: string }>(
				`archive-output-${operationId}`,
				(event) => {
					if (!counter) return;
					const done = counter.push(event.payload.data);
					updateTransferProgress(operationId, done, total, percentOf(done, total) ?? 0);
				}
			);

			const outcome = await start(operationId);
			completeTransfer(operationId);
			addToast(t(messageKey, { name: outcome.produced, tool: outcome.tool }), 'success');
			await refresh();
		} catch (err) {
			// A cancelled run ends with the tool being killed, which surfaces
			// as a non-zero exit. That is the expected outcome, not an error
			// worth shouting about.
			if (cancelled) {
				removeTransfer(operationId);
			} else {
				failTransfer(operationId, String(err));
				addToast(String(err), 'error');
			}
		} finally {
			unlistenTotal?.();
			unlistenOutput?.();
			archiveBusy = false;
		}
	}

	function handleCompress(format: ArchiveFormat): void {
		const entry = contextMenu?.entry;
		if (!entry || !connectionId) return;
		const dir = getCurrentPath(connectionId);
		const name = `${entry.name}.${FORMAT_EXTENSION[format]}`;
		void runArchive(
			name,
			(operationId) => archiveCreate(connectionId, dir, [entry.name], name, format, operationId),
			'explorer.archive_created',
			false
		);
	}

	function handleExtract(): void {
		const entry = contextMenu?.entry;
		if (!entry || !connectionId) return;
		const dir = getCurrentPath(connectionId);
		void runArchive(
			entry.name,
			(operationId) => archiveExtract(connectionId, dir, entry.name, operationId),
			'explorer.archive_extracted',
			true
		);
	}

	async function handleDownload(): Promise<void> {
		if (!connectionId || !contextMenu?.entry) return;
		const entry = contextMenu.entry;
		closeContextMenu();

		await downloadEntry(entry);
	}

	/** Ask where to save `entry`, then fetch it there with a row and a cancel. */
	async function downloadEntry(entry: FileEntry): Promise<void> {
		if (!connectionId) return;
		const conn = connectionId;
		const localPath = await save({ defaultPath: entry.name });
		if (!localPath) return;

		try {
			await runTransfer({
				kind: 'downloading',
				connectionId: conn,
				filename: entry.name,
				totalBytes: entry.size,
				start: (id) => sftpDownload(conn, entry.path, localPath, id)
			});
		} catch (err) {
			addToast(t('explorer.download_failed', { error: errorText(err) }), 'error');
		}
	}

	/** An error's own words, without the "Error: " a thrown Error adds. */
	function errorText(err: unknown): string {
		return err instanceof Error ? err.message : String(err);
	}

	async function handleEdit(): Promise<void> {
		if (!connectionId || !contextMenu?.entry) return;
		const entry = contextMenu.entry;
		closeContextMenu();

		try {
			const content = await sftpReadFile(connectionId, entry.path);
			await openEditor(connectionId, entry.path, entry.name, content);
		} catch (err) {
			addToast(t('explorer.open_file_error', { error: String(err) }), 'error');
		}
	}

	// Asked in Reach's own dialog, over everything: a bar at the top of the
	// list scrolled away with it, out of sight in a long folder (#144).
	async function handleDelete(): Promise<void> {
		if (!contextMenu?.entry) return;
		const entry = contextMenu.entry;
		const id = connectionId;
		closeContextMenu();
		if (!id) return;
		if (!(await ask(t('explorer.delete_confirm', { name: entry.name }), { confirmLabel: t('common.delete') }))) return;
		try {
			await sftpDelete(id, entry.path);
			if (id === connectionId) refresh();
		} catch (err) {
			error = `Delete failed: ${err}`;
		}
	}

	function startRename(): void {
		if (!contextMenu?.entry) return;
		renaming = { entry: contextMenu.entry, newName: contextMenu.entry.name };
		closeContextMenu();
	}

	async function commitRename(): Promise<void> {
		if (!connectionId || !renaming) return;
		const { entry, newName } = renaming;
		const trimmed = newName.trim();
		renaming = undefined;

		if (!trimmed || trimmed === entry.name) return;

		const parent = entry.path.replace(/\/[^/]+\/?$/, '') || '/';
		const newPath = parent === '/' ? `/${trimmed}` : `${parent}/${trimmed}`;

		try {
			await sftpRename(connectionId, entry.path, newPath);
			refresh();
		} catch (err) {
			error = `Rename failed: ${err}`;
		}
	}

	function handleRenameKeydown(e: KeyboardEvent): void {
		if (e.key === 'Enter') {
			e.preventDefault();
			commitRename();
		} else if (e.key === 'Escape') {
			renaming = undefined;
		}
	}

	let previewFile = $state<{ name: string; path: string; content: string; size: number } | undefined>();

	async function handlePreview(): Promise<void> {
		if (!connectionId || !contextMenu?.entry || contextMenu.entry.isDirectory) return;
		const entry = contextMenu.entry;
		closeContextMenu();
		try {
			const content = await sftpReadFile(connectionId, entry.path);
			previewFile = { name: entry.name, path: entry.path, content, size: entry.size };
		} catch (err) {
			addToast(t('explorer.open_file_error', { error: String(err) }), 'error');
		}
	}

	let pathInput = $state('');
	let editingPath = $state(false);

	function startPathEdit(): void {
		pathInput = currentPath;
		editingPath = true;
	}

	function commitPathEdit(): void {
		const p = pathInput.trim();
		editingPath = false;
		if (p && p !== currentPath) {
			loadDirectory(p.startsWith('/') ? p : '/' + p);
		}
	}

	function handlePathKeydown(e: KeyboardEvent): void {
		if (e.key === 'Enter') { e.preventDefault(); commitPathEdit(); }
		else if (e.key === 'Escape') { editingPath = false; }
	}

	async function copyToClipboard(text: string): Promise<void> {
		try {
			await navigator.clipboard.writeText(text);
			addToast(t('explorer.copied'), 'success');
		} catch {
			addToast(t('toast.copy_failed'), 'error');
		}
	}

	function handleCopyPath(): void {
		if (!contextMenu?.entry) return;
		copyToClipboard(contextMenu.entry.path);
		closeContextMenu();
	}

	function handleCopyFilename(): void {
		if (!contextMenu?.entry) return;
		copyToClipboard(contextMenu.entry.name);
		closeContextMenu();
	}

	async function handleQuickDownload(entry: FileEntry): Promise<void> {
		await downloadEntry(entry);
	}

	let creatingFolder = $state<string | undefined>();
	let creatingFile = $state<string | undefined>();

	function handleNewFolder(): void {
		closeContextMenu();
		creatingFile = undefined;
		creatingFolder = '';
	}

	function handleNewFile(): void {
		closeContextMenu();
		creatingFolder = undefined;
		creatingFile = '';
	}

	function handleNewFolderKeydown(e: KeyboardEvent): void {
		if (e.key === 'Enter') {
			e.preventDefault();
			commitNewFolder();
		} else if (e.key === 'Escape') {
			creatingFolder = undefined;
		}
	}

	function handleNewFileKeydown(e: KeyboardEvent): void {
		if (e.key === 'Enter') {
			e.preventDefault();
			commitNewFile();
		} else if (e.key === 'Escape') {
			creatingFile = undefined;
		}
	}

	async function commitNewFolder(): Promise<void> {
		if (!connectionId || creatingFolder === undefined) return;
		const name = creatingFolder.trim();
		creatingFolder = undefined;

		if (!name) return;

		const path = currentPath === '/' ? `/${name}` : `${currentPath}/${name}`;

		try {
			await sftpMkdir(connectionId, path);
			refresh();
		} catch (err) {
			error = `Create folder failed: ${err}`;
		}
	}

	async function commitNewFile(): Promise<void> {
		if (!connectionId || creatingFile === undefined) return;
		const name = creatingFile.trim();
		creatingFile = undefined;

		if (!name) return;

		const path = currentPath === '/' ? `/${name}` : `${currentPath}/${name}`;

		try {
			await sftpTouch(connectionId, path);
			refresh();
		} catch (err) {
			error = `Create file failed: ${err}`;
		}
	}

	// ---- The terminal's folder (#162) ----------------------------------------

	let following = $derived(getFollowPath());

	/** Show the folder this connection's terminal is in. `quiet` while
	 *  following: a server that cannot say is told once, when it is turned on. */
	async function goToTerminalFolder(quiet = false): Promise<void> {
		if (!connectionId) return;
		const conn = connectionId;
		try {
			const cwd = await sftpTerminalCwd(conn);
			if (conn !== connectionId) return;
			if (!cwd) {
				if (!quiet) addToast(t('explorer.terminal_folder_unknown'), 'info');
				return;
			}
			if (cwd !== getCurrentPath(conn)) await loadDirectory(cwd);
		} catch (err) {
			if (!quiet) addToast(errorText(err), 'error');
		}
	}

	function toggleFollow(): void {
		toggleFollowPath();
		if (getFollowPath()) void goToTerminalFolder();
	}

	// While following: look again shortly after each line typed into the
	// terminal (a `cd` takes effect as it runs), and on another connection.
	$effect(() => {
		if (!connectionId || !following) return;
		void linesEntered(connectionId);
		const timer = setTimeout(() => void goToTerminalFolder(true), 350);
		return () => clearTimeout(timer);
	});

	async function loadDirectory(path: string): Promise<void> {
		if (!connectionId) return;
		loading = true;
		error = undefined;
		fileSearch = '';
		try {
			const result = await sftpListDir(connectionId, path);
			setCurrentPath(connectionId, path);
			setEntries(
				connectionId,
				result.map((e) => ({
					name: e.name,
					path: e.path,
					isDirectory: e.isDirectory,
					size: e.size,
					modified: e.modified,
					permissions: e.permissions,
					owner: e.owner,
					group: e.group
				}))
			);
		} catch (err) {
			error = String(err);
		} finally {
			loading = false;
		}
	}

	function navigateTo(path: string): void {
		loadDirectory(path);
	}

	function navigateUp(): void {
		const parent = currentPath.replace(/\/[^/]+\/?$/, '') || '/';
		loadDirectory(parent);
	}

	function handleNodeClick(entry: FileEntry): void {
		if (entry.isDirectory) {
			loadDirectory(entry.path);
		}
	}

	function refresh(): void {
		loadDirectory(currentPath);
	}

	function extractFilename(filePath: string): string {
		const segments = filePath.replace(/\\/g, '/').split('/');
		return segments[segments.length - 1] || filePath;
	}

	function buildRemotePath(remoteDirPath: string, filename: string): string {
		if (remoteDirPath.endsWith('/')) {
			return remoteDirPath + filename;
		}
		return remoteDirPath + '/' + filename;
	}

	async function uploadFile(localPath: string): Promise<void> {
		if (!connectionId) return;
		const conn = connectionId;

		const filename = extractFilename(localPath);
		const remotePath = buildRemotePath(currentPath, filename);

		try {
			await runTransfer({
				kind: 'uploading',
				connectionId: conn,
				filename,
				totalBytes: 0,
				start: (id) => sftpUpload(conn, localPath, remotePath, id)
			});
		} catch (err) {
			addToast(t('explorer.upload_failed', { error: errorText(err) }), 'error');
		}
	}

	async function handleDrop(paths: string[]): Promise<void> {
		if (!connectionId) return;

		if (paths.length === 0) {
			addToast(t('explorer.drop_no_files'), 'error');
			return;
		}

		if (uploading) return;
		uploading = true;

		try {
			for (const localPath of paths) {
				await uploadFile(localPath);
			}
		} finally {
			uploading = false;
			refresh();
		}
	}

	// Load initial directory only when connectionId changes.
	// This $effect intentionally sets prevConnectionId as a guard to avoid
	// redundant network calls -- it cannot be replaced with $derived.
	$effect(() => {
		const connId = connectionId;
		if (connId && connId !== prevConnectionId) {
			prevConnectionId = connId;
			const path = getCurrentPath(connId);
			loadDirectory(path);
		}
		if (!connId) {
			prevConnectionId = undefined;
		}
	});

	// Set up Tauri native drag-and-drop listener
	onMount(() => {
		let unlistenDragDrop: (() => void) | undefined;

		getCurrentWebview()
			.onDragDropEvent((event) => {
				if (event.payload.type === 'over') {
					dragging = true;
				} else if (event.payload.type === 'drop') {
					dragging = false;
					handleDrop(event.payload.paths);
				} else if (event.payload.type === 'leave') {
					dragging = false;
				}
			})
			.then((unlisten) => {
				unlistenDragDrop = unlisten;
			});

		return () => {
			unlistenDragDrop?.();
		};
	});

	function formatTransferProgress(transfer: Transfer): string {
		// Archive progress counts files, not bytes: the tools name each file
		// as they reach it and never report a size. Showing megabytes here
		// would be a number we do not have.
		if (transfer.status === 'archiving') {
			if (transfer.totalBytes > 0) {
				return t('explorer.archive_files_progress', {
					done: transfer.bytesTransferred,
					total: transfer.totalBytes
				});
			}
			return t('explorer.archive_busy');
		}
		if (transfer.totalBytes > 0) {
			const mbTransferred = (transfer.bytesTransferred / (1024 * 1024)).toFixed(1);
			const mbTotal = (transfer.totalBytes / (1024 * 1024)).toFixed(1);
			return `${mbTransferred} / ${mbTotal} MB`;
		}
		return `${transfer.percent}%`;
	}
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
	bind:this={explorerEl}
	class="explorer-root"
	onclick={closeContextMenu}
	onkeydown={() => {}}
>
{#if !connectionId}
	<div class="empty-state">
		<svg width="24" height="24" viewBox="0 0 24 24" fill="none" class="empty-icon">
			<path
				d="M3 7v10a2 2 0 002 2h14a2 2 0 002-2V9a2 2 0 00-2-2h-6l-2-2H5a2 2 0 00-2 2z"
				stroke="currentColor"
				stroke-width="1.5"
				stroke-linecap="round"
				stroke-linejoin="round"
			/>
		</svg>
		<span class="empty-text">{t('explorer.connect_to_browse')}</span>
	</div>
{:else}
	<div class="explorer">
		<div class="toolbar">
			<button
				class="tool-btn"
				onclick={navigateUp}
				disabled={currentPath === '/'}
				aria-label={t('explorer.go_parent')}
				type="button"
			>
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<path
						d="M15 18l-6-6 6-6"
						stroke="currentColor"
						stroke-width="1.8"
						stroke-linecap="round"
						stroke-linejoin="round"
					/>
				</svg>
			</button>

			<button class="tool-btn" onclick={refresh} aria-label={t('explorer.refresh_dir')} type="button">
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<path
						d="M23 4v6h-6M1 20v-6h6"
						stroke="currentColor"
						stroke-width="1.8"
						stroke-linecap="round"
						stroke-linejoin="round"
					/>
					<path
						d="M3.51 9a9 9 0 0114.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0020.49 15"
						stroke="currentColor"
						stroke-width="1.8"
						stroke-linecap="round"
						stroke-linejoin="round"
					/>
				</svg>
			</button>

			<button
				class="tool-btn"
				onclick={() => goToTerminalFolder()}
				aria-label={t('explorer.go_terminal_folder')}
				title={t('explorer.go_terminal_folder')}
				type="button"
			>
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<path d="M4 17l6-5-6-5M12 19h8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
				</svg>
			</button>

			<button
				class="tool-btn"
				class:on={following}
				onclick={toggleFollow}
				aria-pressed={following}
				aria-label={t('explorer.follow_terminal')}
				title={following ? t('explorer.follow_terminal_on') : t('explorer.follow_terminal')}
				type="button"
			>
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<path d="M10 13a5 5 0 007.5.5l3-3a5 5 0 00-7-7l-1.7 1.7M14 11a5 5 0 00-7.5-.5l-3 3a5 5 0 007 7l1.7-1.7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
				</svg>
			</button>

			<button
				class="tool-btn"
				class:on={view.details}
				onclick={toggleDetailsView}
				aria-pressed={view.details}
				aria-label={t('explorer.details_view')}
				title={t('explorer.details_view')}
				type="button"
			>
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<path d="M3 5h18M3 12h18M3 19h18M9 5v14M15 5v14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>
				</svg>
			</button>

			<div class="explorer-search">
				<svg width="11" height="11" viewBox="0 0 24 24" fill="none" class="explorer-search-icon">
					<circle cx="11" cy="11" r="8" stroke="currentColor" stroke-width="2"/>
					<path d="M21 21l-4.35-4.35" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
				</svg>
				<input
					class="explorer-search-input"
					type="text"
					placeholder={t('explorer.search_placeholder')}
					bind:value={fileSearch}
				/>
				{#if fileSearch}
					<button class="explorer-search-clear" onclick={() => (fileSearch = '')} type="button" aria-label={t('common.clear_search')}>
						<svg width="8" height="8" viewBox="0 0 10 10" fill="none">
							<path d="M1 1l8 8M9 1L1 9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>
						</svg>
					</button>
				{/if}
			</div>
		</div>

		<div class="breadcrumb-bar">
			{#if editingPath}
				<input
					class="path-input"
					type="text"
					bind:value={pathInput}
					onkeydown={handlePathKeydown}
					onblur={commitPathEdit}
					use:autoFocus
				/>
			{:else}
				<!-- svelte-ignore a11y_no_static_element_interactions -->
				<div class="breadcrumb-segments" ondblclick={startPathEdit}>
					{#each pathSegments as segment, i (segment.path)}
						<!-- The root is itself "/": a separator after it read "/ / usr". -->
						{#if i > 0 && pathSegments[i - 1].name !== '/'}
							<span class="breadcrumb-sep">/</span>
						{/if}
						<button
							class="breadcrumb-segment"
							class:active={i === pathSegments.length - 1}
							onclick={() => navigateTo(segment.path)}
							type="button"
						>
							{segment.name}
						</button>
					{/each}
				</div>
			{/if}
		</div>

		{#if error}
			<div class="error-message">
				<span class="error-text">{error}</span>
				<button class="retry-btn" onclick={refresh} type="button">{t('explorer.retry')}</button>
			</div>
		{/if}

		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div class="file-list" class:drag-over={dragging} class:details={!!columns} style={detailStyle} oncontextmenu={openBackgroundContextMenu}>
			{#if columns}
				<div
					class="detail-header"
					role="row"
					tabindex="-1"
					oncontextmenu={(e) => { e.preventDefault(); e.stopPropagation(); columnMenu = { x: e.clientX, y: e.clientY }; }}
				>
					<span></span>
					{#each ['name', ...columns] as key (key)}
						<button
							class="col-head"
							class:num={key === 'size'}
							role="columnheader"
							aria-sort={ariaSort(key as SortKey)}
							title={t('explorer.columns_hint')}
							onclick={() => sortBy(key as SortKey)}
							type="button"
						>
							{t(COLUMN_LABEL[key as SortKey])}
							{#if view.sort === key}
								<span class="sort-mark" aria-hidden="true">{view.desc ? '▾' : '▴'}</span>
							{/if}
						</button>
					{/each}
				</div>
			{/if}
			{#if dragging}
				<div class="drop-overlay">
					<div class="drop-overlay-content">
						<svg width="24" height="24" viewBox="0 0 24 24" fill="none" class="drop-icon">
							<path
								d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4"
								stroke="currentColor"
								stroke-width="1.5"
								stroke-linecap="round"
								stroke-linejoin="round"
							/>
							<polyline
								points="17 8 12 3 7 8"
								stroke="currentColor"
								stroke-width="1.5"
								stroke-linecap="round"
								stroke-linejoin="round"
							/>
							<line
								x1="12"
								y1="3"
								x2="12"
								y2="15"
								stroke="currentColor"
								stroke-width="1.5"
								stroke-linecap="round"
								stroke-linejoin="round"
							/>
						</svg>
						<span class="drop-text">{t('explorer.drop_to_upload')}</span>
					</div>
				</div>
			{/if}

			{#if activeTransfers.length > 0}
				<div class="transfer-list">
					{#each activeTransfers as transfer (transfer.id)}
						<div class="transfer-item">
							<div class="transfer-info">
								{#if transfer.status === 'archiving'}
									<svg width="12" height="12" viewBox="0 0 24 24" fill="none" class="transfer-icon">
										<rect x="3" y="7" width="18" height="13" rx="2" stroke="currentColor" stroke-width="2"/>
										<path d="M3 7l2-3h14l2 3" stroke="currentColor" stroke-width="2" stroke-linejoin="round"/>
									</svg>
								{:else if transfer.status === 'downloading'}
									<svg width="12" height="12" viewBox="0 0 24 24" fill="none" class="transfer-icon download">
										<path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
										<polyline points="7 10 12 15 17 10" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
										<line x1="12" y1="15" x2="12" y2="3" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
									</svg>
								{:else}
									<svg width="12" height="12" viewBox="0 0 24 24" fill="none" class="transfer-icon">
										<path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
										<polyline points="17 8 12 3 7 8" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
										<line x1="12" y1="3" x2="12" y2="15" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
									</svg>
								{/if}
								<span class="transfer-filename">{transfer.filename}</span>
								<span class="transfer-progress-text">{formatTransferProgress(transfer)}</span>
								{#if transfer.cancel}
									<button
										class="transfer-cancel"
										onclick={() => transfer.cancel?.()}
										type="button"
										title={t('explorer.archive_cancel')}
										aria-label={t('explorer.archive_cancel')}
									>
										<svg width="12" height="12" viewBox="0 0 24 24" fill="none">
											<line x1="18" y1="6" x2="6" y2="18" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
											<line x1="6" y1="6" x2="18" y2="18" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
										</svg>
									</button>
								{/if}
							</div>
							<div class="transfer-bar-track">
								<div class="transfer-bar-fill" style="width: {transfer.percent}%"></div>
							</div>
						</div>
					{/each}
				</div>
			{/if}

			<!-- Rows the shape of the ones coming, in place of the folder being
			     left: with the old list still up and a spinner above it, a click
			     on a folder looked as if it had done nothing. -->
			{#if loading}
				<div class="skeleton" role="status" aria-label={t('common.loading')}>
					{#each [62, 48, 70, 40, 56, 66, 44, 52] as w, i (i)}
						<div class="skeleton-row" aria-hidden="true">
							<span class="skeleton-icon"></span>
							<span class="skeleton-bar" style:width="{w}%"></span>
							<span class="skeleton-perm"></span>
						</div>
					{/each}
				</div>
			{/if}

			{#if creatingFolder !== undefined}
				<div class="rename-row">
					<svg width="16" height="16" viewBox="0 0 24 24" fill="none" class="new-folder-icon">
						<path d="M3 7v10a2 2 0 002 2h14a2 2 0 002-2V9a2 2 0 00-2-2h-6l-2-2H5a2 2 0 00-2 2z" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
					</svg>
					<input
						class="rename-input"
						type="text"
						placeholder={t('explorer.folder_name')}
						value={creatingFolder}
						oninput={(e) => { creatingFolder = e.currentTarget.value; }}
						onkeydown={handleNewFolderKeydown}
						onblur={commitNewFolder}
						use:autoFocus
					/>
				</div>
			{/if}

			{#if creatingFile !== undefined}
				<div class="rename-row">
					<svg width="16" height="16" viewBox="0 0 24 24" fill="none" class="new-folder-icon">
						<path d="M14 2H6a2 2 0 00-2 2v16a2 2 0 002 2h12a2 2 0 002-2V8z" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<polyline points="14 2 14 8 20 8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
					</svg>
					<input
						class="rename-input"
						type="text"
						placeholder={t('explorer.file_name')}
						value={creatingFile}
						oninput={(e) => { creatingFile = e.currentTarget.value; }}
						onkeydown={handleNewFileKeydown}
						onblur={commitNewFile}
						use:autoFocus
					/>
				</div>
			{/if}

			{#if sortedEntries.length === 0 && !loading && creatingFolder === undefined}
				<div class="empty-dir">
					<span class="empty-dir-text">{t('explorer.empty')}</span>
				</div>
			{:else if !loading}
				{#each sortedEntries as entry (entry.path)}
					{#if renaming && renaming.entry.path === entry.path}
						<div class="rename-row">
							<input
								class="rename-input"
								type="text"
								value={renaming.newName}
								oninput={(e) => { if (renaming) renaming.newName = e.currentTarget.value; }}
								onkeydown={handleRenameKeydown}
								onblur={commitRename}
								use:autoFocus
							/>
						</div>
					{:else}
						<FileNode {entry} {columns} active={contextMenu?.entry?.path === entry.path} onpressstart={() => handlePressStart(entry)} ondragout={() => beginDragOut(entry)} onclick={() => handleNodeClick(entry)} oncontextmenu={(e) => openContextMenu(e, entry)} ondownload={!entry.isDirectory ? () => handleQuickDownload(entry) : undefined} />
					{/if}
				{/each}
			{/if}
		</div>
	</div>
{/if}

{#if columnMenu}
	<DbMenu x={columnMenu.x} y={columnMenu.y} items={columnMenuItems()} onclose={() => (columnMenu = undefined)} />
{/if}

{#if previewFile}
	<!-- svelte-ignore a11y_no_static_element_interactions -->
	<div class="preview-overlay" onclick={() => (previewFile = undefined)} onkeydown={(e) => { if (e.key === 'Escape') previewFile = undefined; }}>
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div class="preview-box" onclick={(e) => e.stopPropagation()} onkeydown={() => {}}>
			<div class="preview-header">
				<span class="preview-filename">{previewFile.name}</span>
				<span class="preview-path">{previewFile.path}</span>
				<button class="preview-close" onclick={() => (previewFile = undefined)} type="button" aria-label={t('explorer.close_preview')}>
					<svg width="12" height="12" viewBox="0 0 10 10" fill="none">
						<path d="M1 1l8 8M9 1L1 9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>
					</svg>
				</button>
			</div>
			<pre class="preview-content">{previewFile.content}</pre>
		</div>
	</div>
{/if}

{#if contextMenu}
	<ContextMenuBackdrop onclose={closeContextMenu} />
	<div
		class="context-menu pop-in"
		out:fadeAway|global={{ duration: MENU_EXIT_MS }}
		use:positionMenu={{ x: contextMenu.x, y: contextMenu.y }}
	>
		{#if contextMenu.entry}
			{#if !contextMenu.entry.isDirectory}
				<button class="context-item" onclick={handlePreview} type="button">
					<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
						<path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<circle cx="12" cy="12" r="3" stroke="currentColor" stroke-width="1.5"/>
					</svg>
					{t('explorer.preview')}
				</button>
				<button class="context-item" onclick={handleEdit} type="button">
					<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
						<path d="M14 2H6a2 2 0 00-2 2v16a2 2 0 002 2h12a2 2 0 002-2V8z" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<polyline points="14 2 14 8 20 8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<line x1="16" y1="13" x2="8" y2="13" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<line x1="16" y1="17" x2="8" y2="17" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
					</svg>
					{t('explorer.edit')}
				</button>
				<button class="context-item" onclick={handleDownload} type="button">
					<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
						<path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<polyline points="7 10 12 15 17 10" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<line x1="12" y1="15" x2="12" y2="3" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
					</svg>
					{t('explorer.download')}
				</button>
			{/if}
			{#if contextMenu.entry.isDirectory}
				<button class="context-item" onclick={() => { if (contextMenu?.entry) cdToFolder(contextMenu.entry); closeContextMenu(); }} type="button">
					<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
						<polyline points="4 17 10 11 4 5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
						<line x1="12" y1="19" x2="20" y2="19" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
					</svg>
					{t('explorer.cd_here')}
				</button>
			{/if}
			<button class="context-item" onclick={handleCopyPath} type="button">
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<rect x="9" y="9" width="13" height="13" rx="2" stroke="currentColor" stroke-width="1.5"/>
					<path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1" stroke="currentColor" stroke-width="1.5"/>
				</svg>
				{t('explorer.copy_path')}
			</button>
			<button class="context-item" onclick={handleCopyFilename} type="button">
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<rect x="9" y="9" width="13" height="13" rx="2" stroke="currentColor" stroke-width="1.5"/>
					<path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1" stroke="currentColor" stroke-width="1.5"/>
				</svg>
				{t('explorer.copy_filename')}
			</button>
			{#if creatableFormats(tools).length > 0 || isExtractable(contextMenu.entry.name, tools)}
				<button
					class="context-item"
					onclick={(e) => {
						// The explorer root closes the menu on any click inside it,
						// which is right for every item that acts and dismisses. This
						// one only expands a group, so the click must stop here.
						e.stopPropagation();
						archiveOpen = !archiveOpen;
					}}
					type="button"
					aria-expanded={archiveOpen}
				>
					<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
						<rect x="3" y="7" width="18" height="13" rx="2" stroke="currentColor" stroke-width="1.5"/>
						<path d="M3 7l2-3h14l2 3" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/>
						<line x1="10" y1="12" x2="14" y2="12" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
					</svg>
					{t('explorer.archive')}
					<span class="context-chevron" class:open={archiveOpen}>›</span>
				</button>
				{#if archiveOpen}
					{#if isExtractable(contextMenu.entry.name, tools)}
						<button class="context-item sub" onclick={handleExtract} type="button" disabled={archiveBusy}>
							{t('explorer.archive_extract')}
						</button>
					{/if}
					{#each creatableFormats(tools) as format (format)}
						<button
							class="context-item sub"
							onclick={() => handleCompress(format)}
							type="button"
							disabled={archiveBusy}
						>
							{t('explorer.archive_compress')} .{FORMAT_EXTENSION[format]}
						</button>
					{/each}
				{/if}
			{/if}
			<button class="context-item" onclick={startRename} type="button">
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<path d="M17 3a2.83 2.83 0 114 4L7.5 20.5 2 22l1.5-5.5L17 3z" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				</svg>
				{t('explorer.rename')}
			</button>
			<button class="context-item danger" onclick={handleDelete} type="button">
				<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
					<polyline points="3 6 5 6 21 6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
					<path d="M19 6v14a2 2 0 01-2 2H7a2 2 0 01-2-2V6m3 0V4a2 2 0 012-2h4a2 2 0 012 2v2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				</svg>
				{t('explorer.delete')}
			</button>
			<div class="context-sep"></div>
		{/if}
		<button class="context-item" onclick={handleNewFile} type="button">
			<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
				<path d="M14 2H6a2 2 0 00-2 2v16a2 2 0 002 2h12a2 2 0 002-2V8z" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				<polyline points="14 2 14 8 20 8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				<line x1="12" y1="11" x2="12" y2="17" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				<line x1="9" y1="14" x2="15" y2="14" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
			</svg>
			{t('explorer.new_file')}
		</button>
		<button class="context-item" onclick={handleNewFolder} type="button">
			<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
				<path d="M22 19a2 2 0 01-2 2H4a2 2 0 01-2-2V5a2 2 0 012-2h5l2 3h9a2 2 0 012 2z" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				<line x1="12" y1="11" x2="12" y2="17" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				<line x1="9" y1="14" x2="15" y2="14" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
			</svg>
			{t('explorer.new_folder')}
		</button>
		<div class="context-sep"></div>
		<button class="context-item" onclick={() => { closeContextMenu(); refresh(); }} type="button">
			<svg width="14" height="14" viewBox="0 0 24 24" fill="none">
				<path d="M23 4v6h-6M1 20v-6h6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				<path d="M3.51 9a9 9 0 0114.85-3.36L23 10M1 14l4.64 4.36A9 9 0 0020.49 15" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
			</svg>
			{t('explorer.refresh')}
		</button>
	</div>
{/if}
</div>

<style>
	.empty-state {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 8px;
		padding: 24px 12px;
	}

	.empty-icon {
		color: var(--color-text-secondary);
		opacity: 0.4;
	}

	.empty-text {
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
		opacity: 0.6;
	}

	.explorer {
		display: flex;
		flex-direction: column;
		height: 100%;
		overflow: hidden;
	}

	.toolbar {
		display: flex;
		align-items: center;
		gap: 2px;
		padding: 4px 6px;
		border-bottom: 1px solid var(--color-border);
	}

	.tool-btn {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 26px;
		height: 26px;
		border: none;
		border-radius: var(--radius-btn);
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		transition: background-color var(--duration-default) var(--ease-default),
			color var(--duration-default) var(--ease-default);
	}

	.tool-btn:hover {
		background-color: var(--color-surface-hover);
		color: var(--color-text-primary);
	}

	/* Following the terminal: lit while on. */
	.tool-btn.on {
		color: var(--color-accent);
		background-color: var(--color-surface-hover);
	}

	.tool-btn:disabled {
		opacity: 0.3;
		cursor: default;
	}

	.tool-btn:disabled:hover {
		background-color: transparent;
		color: var(--color-text-secondary);
	}

	.explorer-search {
		display: flex;
		align-items: center;
		gap: 4px;
		flex: 1;
		min-width: 0;
		padding: 3px 6px;
		background: var(--color-bg-primary);
		border: 1px solid var(--color-border);
		border-radius: 5px;
		margin-left: 4px;
	}

	.explorer-search:focus-within {
		border-color: var(--color-accent);
	}

	.explorer-search-icon {
		flex-shrink: 0;
		color: var(--color-text-secondary);
		opacity: 0.4;
	}

	.explorer-search-input {
		flex: 1;
		min-width: 0;
		padding: 0;
		border: none;
		background: transparent;
		color: var(--color-text-primary);
		font-family: var(--font-sans);
		font-size: 0.625rem;
		outline: none;
	}

	.explorer-search-input::placeholder {
		color: var(--color-text-secondary);
		opacity: 0.5;
	}

	.explorer-search-clear {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 14px;
		height: 14px;
		border: none;
		border-radius: 3px;
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		flex-shrink: 0;
	}

	.explorer-search-clear:hover {
		background: var(--color-surface-active);
	}

	.breadcrumb-bar {
		display: flex;
		align-items: center;
		padding: 4px 8px;
		border-bottom: 1px solid var(--color-border);
		overflow-x: auto;
		scrollbar-width: none;
		flex-shrink: 0;
	}

	.breadcrumb-segments {
		display: flex;
		align-items: center;
		flex: 1;
		min-width: 0;
	}

	.path-input {
		width: 100%;
		padding: 2px 4px;
		border: 1px solid var(--color-accent);
		border-radius: 4px;
		background: var(--color-bg-primary);
		color: var(--color-text-primary);
		font-family: var(--font-mono, monospace);
		font-size: 0.6875rem;
		outline: none;
	}

	.breadcrumb-bar::-webkit-scrollbar {
		display: none;
	}

	.breadcrumb-sep {
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
		opacity: 0.4;
		padding: 0 1px;
		flex-shrink: 0;
	}

	.breadcrumb-segment {
		border: none;
		background: transparent;
		color: var(--color-text-secondary);
		font-family: var(--font-sans);
		font-size: 0.6875rem;
		cursor: pointer;
		padding: 2px 4px;
		border-radius: var(--radius-btn);
		white-space: nowrap;
		flex-shrink: 0;
		transition: background-color var(--duration-default) var(--ease-default),
			color var(--duration-default) var(--ease-default);
	}

	.breadcrumb-segment:hover {
		background-color: var(--color-surface-hover);
		color: var(--color-text-primary);
	}

	.breadcrumb-segment.active {
		color: var(--color-text-primary);
	}

	.error-message {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 6px 8px;
		background-color: color-mix(in srgb, var(--color-danger) 10%, transparent);
		border-bottom: 1px solid color-mix(in srgb, var(--color-danger) 20%, transparent);
	}

	.error-text {
		font-size: 0.6875rem;
		color: var(--color-danger);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		flex: 1;
		min-width: 0;
	}

	.retry-btn {
		border: none;
		background: transparent;
		color: var(--color-danger);
		font-family: var(--font-sans);
		font-size: 0.6875rem;
		font-weight: 500;
		cursor: pointer;
		padding: 2px 6px;
		border-radius: var(--radius-btn);
		flex-shrink: 0;
		transition: background-color var(--duration-default) var(--ease-default);
	}

	.retry-btn:hover {
		background-color: color-mix(in srgb, var(--color-danger) 15%, transparent);
	}

	.file-list {
		flex: 1;
		overflow-y: auto;
		position: relative;
		transition: border-color 0.15s ease;
	}

	.file-list.details {
		overflow-x: auto;
	}

	/* Stays in view while the list scrolls down; right-click to pick columns. */
	.detail-header {
		position: sticky;
		top: 0;
		z-index: 1;
		display: grid;
		grid-template-columns: var(--detail-cols);
		min-width: var(--detail-min);
		column-gap: 12px;
		padding: 0 8px;
		border-bottom: 1px solid var(--color-border);
		background-color: var(--color-bg-secondary, var(--color-surface));
	}

	.col-head {
		display: flex;
		align-items: center;
		gap: 2px;
		min-width: 0;
		padding: 5px 0;
		border: none;
		background: transparent;
		color: var(--color-text-secondary);
		font-family: var(--font-sans);
		font-size: 0.6875rem;
		font-weight: 600;
		text-align: left;
		white-space: nowrap;
		overflow: hidden;
		cursor: pointer;
	}

	.col-head:hover,
	.col-head[aria-sort='ascending'],
	.col-head[aria-sort='descending'] {
		color: var(--color-text-primary);
	}

	.col-head:focus-visible {
		outline: 1px solid var(--color-accent);
		outline-offset: -1px;
	}

	.sort-mark {
		font-size: 0.625rem;
	}

	.file-list::-webkit-scrollbar {
		width: 6px;
	}

	.file-list::-webkit-scrollbar-track {
		background: transparent;
	}

	.file-list::-webkit-scrollbar-thumb {
		background-color: var(--color-surface-strong);
		border-radius: 3px;
	}

	.file-list.drag-over {
		outline: 2px dashed rgba(100, 160, 255, 0.5);
		outline-offset: -2px;
		background-color: rgba(100, 160, 255, 0.04);
	}

	.drop-overlay {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		background-color: rgba(100, 160, 255, 0.06);
		z-index: 10;
		pointer-events: none;
	}

	.drop-overlay-content {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 8px;
	}

	.drop-icon {
		color: rgba(100, 160, 255, 0.7);
	}

	.drop-text {
		font-size: 0.6875rem;
		font-weight: 500;
		color: rgba(100, 160, 255, 0.8);
	}

	/* Pinned to the top of the scrolling list rather than scrolling away with
	   it. A directory of a few hundred entries otherwise carries the progress
	   of whatever is running off the top of the window, and the one moment you
	   want it is while you are scrolling around waiting for it. Needs an
	   opaque background: file rows pass underneath. */
	.transfer-cancel {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		margin-left: 6px;
		padding: 2px;
		border: none;
		border-radius: 4px;
		background: transparent;
		color: var(--color-text-secondary, #888);
		cursor: pointer;
	}

	.transfer-cancel:hover {
		background-color: color-mix(in srgb, var(--color-danger) 18%, transparent);
		color: rgb(255, 99, 88);
	}

	.transfer-list {
		position: sticky;
		top: 0;
		z-index: 5;
		background-color: var(--color-bg-elevated, var(--color-bg));
		border-bottom: 1px solid var(--color-border);
		box-shadow: 0 2px 6px rgba(0, 0, 0, 0.18);
	}

	.transfer-item {
		padding: 6px 8px;
		border-bottom: 1px solid var(--color-border);
	}

	.transfer-item:last-child {
		border-bottom: none;
	}

	.transfer-info {
		display: flex;
		align-items: center;
		gap: 6px;
		margin-bottom: 4px;
	}

	.transfer-icon {
		flex-shrink: 0;
		color: var(--color-accent, rgba(100, 160, 255, 0.8));
	}

	.transfer-filename {
		flex: 1;
		font-size: 0.6875rem;
		color: var(--color-text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		min-width: 0;
	}

	.transfer-progress-text {
		flex-shrink: 0;
		font-size: 0.625rem;
		color: var(--color-text-secondary);
		font-variant-numeric: tabular-nums;
	}

	.transfer-bar-track {
		width: 100%;
		height: 2px;
		background-color: var(--color-surface-hover);
		border-radius: 1px;
		overflow: hidden;
	}

	.transfer-bar-fill {
		height: 100%;
		background-color: var(--color-accent, rgba(100, 160, 255, 0.8));
		border-radius: 1px;
		transition: width 0.2s ease;
	}

	/* Rows as tall and laid out as FileNode's: icon, name, permissions. */
	.skeleton-row {
		display: flex;
		align-items: center;
		gap: 8px;
		height: 29px;
		padding: 0 8px;
		border-bottom: 1px solid var(--color-border);
	}

	.skeleton-icon,
	.skeleton-bar,
	.skeleton-perm {
		flex-shrink: 0;
		border-radius: 4px;
		background: linear-gradient(90deg, var(--color-surface-hover) 25%, var(--color-surface-active) 50%, var(--color-surface-hover) 75%);
		background-size: 200% 100%;
		animation: skeleton-shimmer 1.4s ease-in-out infinite;
	}

	.skeleton-icon {
		width: 16px;
		height: 14px;
	}

	.skeleton-bar {
		flex: 0 1 auto;
		height: 9px;
		max-width: 60%;
	}

	.skeleton-perm {
		width: 70px;
		height: 8px;
		margin-left: auto;
		opacity: 0.6;
	}

	/* Compact layout: as short as FileNode's compact rows. */
	:global(html.compact) .skeleton-row {
		height: 25px;
	}

	@keyframes skeleton-shimmer {
		from {
			background-position: 100% 0;
		}
		to {
			background-position: -100% 0;
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.skeleton-icon,
		.skeleton-bar,
		.skeleton-perm {
			animation: none;
		}
	}

	.empty-dir {
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 24px 12px;
	}

	.empty-dir-text {
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
		opacity: 0.6;
	}

	.explorer-root {
		display: contents;
	}

	.preview-overlay {
		position: fixed;
		inset: 0;
		/* Clear of the phone's status and navigation bars (0 on a desktop). */
		padding: var(--safe-top) var(--safe-right) var(--safe-bottom) var(--safe-left);
		z-index: 500;
		display: flex;
		align-items: center;
		justify-content: center;
		background: var(--color-surface-sunken);
		backdrop-filter: blur(4px);
	}

	.preview-box {
		width: min(90vw, 700px);
		max-height: 80vh;
		display: flex;
		flex-direction: column;
		background: var(--color-bg-elevated);
		border: 1px solid var(--color-border);
		border-radius: 10px;
		box-shadow: var(--shadow-elevated);
		overflow: hidden;
	}

	.preview-header {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 10px 14px;
		border-bottom: 1px solid var(--color-border);
		flex-shrink: 0;
	}

	.preview-filename {
		font-size: 0.8125rem;
		font-weight: 600;
		color: var(--color-text-primary);
	}

	.preview-path {
		flex: 1;
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
		opacity: 0.6;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.preview-close {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 24px;
		height: 24px;
		border: none;
		border-radius: 6px;
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		flex-shrink: 0;
	}

	.preview-close:hover {
		background: var(--color-surface-active);
		color: var(--color-text-primary);
	}

	.preview-content {
		flex: 1;
		overflow: auto;
		padding: 12px 16px;
		margin: 0;
		font-family: var(--font-mono, monospace);
		font-size: 0.75rem;
		line-height: 1.5;
		color: var(--color-text-primary);
		white-space: pre-wrap;
		word-break: break-all;
		tab-size: 4;
	}

	.context-item.sub {
		padding-left: 2.25rem;
		font-size: 0.8rem;
		opacity: 0.9;
	}

	.context-item.sub:disabled {
		opacity: 0.45;
		cursor: default;
	}

	.context-chevron {
		margin-left: auto;
		transition: transform 0.12s ease;
	}

	.context-chevron.open {
		transform: rotate(90deg);
	}

	.context-menu {
		position: fixed;
		min-width: 160px;
		padding: 4px 0;
		background-color: var(--color-bg-elevated, var(--color-bg-elevated));
		border: 1px solid var(--color-border);
		border-radius: 8px;
		box-shadow: var(--shadow-elevated);
		z-index: 1000;
	}

	.context-item {
		display: flex;
		align-items: center;
		gap: 8px;
		width: 100%;
		padding: 6px 12px;
		border: none;
		background: transparent;
		color: var(--color-text-primary);
		font-family: var(--font-sans);
		font-size: 0.75rem;
		cursor: pointer;
		text-align: left;
		transition: background-color 0.1s ease;
	}

	.context-item:hover {
		background-color: var(--color-surface-active);
	}

	.context-item.danger {
		color: var(--color-danger, var(--color-danger));
	}

	.context-item.danger:hover {
		background-color: color-mix(in srgb, var(--color-danger) 12%, transparent);
	}

	.context-sep {
		height: 1px;
		margin: 4px 0;
		background-color: var(--color-border);
	}

	.rename-row {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 4px 8px;
		border-bottom: 1px solid var(--color-border);
	}

	.new-folder-icon {
		flex-shrink: 0;
		color: var(--color-text-secondary);
	}

	.transfer-icon.download {
		color: var(--color-success, var(--color-success));
	}

	.rename-input {
		width: 100%;
		padding: 4px 6px;
		border: 1px solid var(--color-accent, #0a84ff);
		border-radius: 4px;
		background-color: var(--color-bg-primary);
		color: var(--color-text-primary);
		font-family: var(--font-sans);
		font-size: 0.75rem;
		outline: none;
	}

</style>
