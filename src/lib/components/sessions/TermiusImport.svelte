<script lang="ts">
	/**
	 * Import hosts from Termius.
	 *
	 * There is no Termius export: the dialog asks the Rust side to read the
	 * local database, decrypt it, and return rows. This component joins them,
	 * lets people pick what comes across, and saves hosts through the same
	 * commands the session editor uses. Passwords and private keys are read
	 * only for the hosts picked, when the import starts, and go straight into
	 * the encrypted vault; they are never written to a file by Reach.
	 */
	import Modal from '#lib/components/shared/Modal.svelte';
	import Button from '#lib/components/shared/Button.svelte';
	import { termiusScan, termiusSecrets } from '#lib/ipc/termius.js';
	import {
		parseTermiusSnapshot,
		termiusFolderPath,
		findExistingTermiusHost,
		findTermiusFolder,
		secretsNeeded,
		termiusSshLines,
		type TermiusAuth,
		type TermiusHost,
		type TermiusImport,
		type TermiusKey,
		type TermiusSecret,
		type TermiusSecretRef
	} from '#lib/sessions/termius-import.js';
	import {
		sessionCreate,
		sessionList,
		sessionListFolders,
		sessionCreateFolder,
		type SessionConfig,
		type Folder,
		type AuthMethod,
		type JumpHostConfig,
		type SshOptions
	} from '#lib/ipc/sessions.js';
	import { sshKeyImport, sshKeyList, type StoredKeyInfo } from '#lib/ipc/sshkeys.js';
	import { snippetCreate, snippetList, type Snippet } from '#lib/ipc/snippets.js';
	import { addToast } from '#lib/state/toasts.svelte.js';
	import { t } from '#lib/state/i18n.svelte.js';

	interface Props {
		open: boolean;
		vaultId?: string | null;
		onsave?: () => void;
	}

	let { open = $bindable(), vaultId = null, onsave }: Props = $props();

	const target = $derived(vaultId ?? null);

	let loading = $state(false);
	let importing = $state(false);
	let error = $state<string | undefined>();
	let imported = $state<TermiusImport | null>(null);
	let existingSessions = $state<SessionConfig[]>([]);
	let savedKeys = $state<StoredKeyInfo[]>([]);
	let savedSnippets = $state<Snippet[]>([]);
	let vaultFolders = $state<Folder[]>([]);
	let selected = $state<Set<string>>(new Set());
	let filter = $state('');
	let keepFolders = $state(true);
	let importSnippets = $state(true);
	let keyFailures = $state<{ name: string; error: string }[]>([]);
	let hostFailures = $state<{ name: string; error: string }[]>([]);

	const hosts = $derived(imported?.hosts ?? []);
	const folders = $derived(imported?.folders ?? []);
	const keys = $derived(imported?.keys ?? []);
	const snippets = $derived(imported?.snippets ?? []);
	const busy = $derived(loading || importing);

	const shownHosts = $derived.by(() => {
		const query = filter.trim().toLowerCase();
		if (!query) return hosts;
		return hosts.filter((host) => {
			const fields = [
				host.name,
				host.host,
				host.username,
				`${host.username ? host.username + '@' : ''}${host.host}:${host.port}`,
				termiusFolderPath(host.folderEid, folders),
				...host.tags
			];
			return fields.some((field) => field.toLowerCase().includes(query));
		});
	});
	const selectableHosts = $derived(shownHosts.filter((host) => !isSaved(host) && !host.missingJump));
	const selectedCount = $derived(selected.size);
	const canImport = $derived(selectedCount > 0 && !busy);
	const hasSshOptions = $derived(
		hosts.some((host) => host.forwardAgent || host.proxyCommand !== null || host.env.length > 0)
	);

	$effect(() => {
		if (open) void load();
	});

	function isSaved(host: TermiusHost): boolean {
		return findExistingTermiusHost(host, existingSessions) !== undefined;
	}

	function savedKeyName(key: TermiusKey): string {
		const wanted = publicKeyId(key.publicKey);
		return savedKeys.find((stored) => wanted && publicKeyId(stored.publicKey) === wanted)?.name ??
			key.name;
	}

	/** The algorithm and base64 body, without a trailing comment. */
	function publicKeyId(publicKey: string | null): string {
		if (!publicKey) return '';
		return publicKey.trim().split(/\s+/).slice(0, 2).join(' ');
	}

	function authLabel(host: TermiusHost): string {
		if (host.auth.type === 'key') {
			const keyId = host.auth.keyId;
			const key = keys.find((candidate) => candidate.id === keyId);
			return t('session.termius_auth_key', { name: key ? savedKeyName(key) : 'Termius key' });
		}
		if (host.auth.type === 'password') return t('session.termius_auth_password');
		return t('session.termius_no_credentials');
	}

	async function load(): Promise<void> {
		loading = true;
		error = undefined;
		imported = null;
		selected = new Set();
		filter = '';
		keepFolders = true;
		importSnippets = true;
		keyFailures = [];
		hostFailures = [];
		try {
			const snapshot = await termiusScan();
			const parsed = parseTermiusSnapshot(snapshot);
			if (!parsed.ok) {
				error =
					parsed.error === 'no_hosts'
						? t('session.import_no_hosts')
						: t('session.termius_unsupported');
				return;
			}
			const [sessions, folderList, keyList, snippetList_] = await Promise.all([
				sessionList(),
				sessionListFolders(),
				sshKeyList().catch(() => []),
				snippetList().catch(() => [])
			]);
			imported = parsed.data;
			existingSessions = sessions;
			vaultFolders = folderList;
			savedKeys = keyList;
			savedSnippets = snippetList_;
			selected = new Set(
				parsed.data.hosts
					.filter((host) => !host.missingJump && !findExistingTermiusHost(host, sessions))
					.map((host) => host.id)
			);
		} catch (err) {
			error = String(err);
		} finally {
			loading = false;
		}
	}

	function toggle(id: string): void {
		const next = new Set(selected);
		if (next.has(id)) next.delete(id);
		else next.add(id);
		selected = next;
	}

	function termiusKeyFor(auth: TermiusAuth): TermiusKey | undefined {
		if (auth.type !== 'key') return undefined;
		return keys.find((key) => key.id === auth.keyId);
	}

	type SecretOf = (row: TermiusSecretRef | null) => TermiusSecret | undefined;

	async function importNeededKeys(chosen: TermiusHost[], secretOf: SecretOf): Promise<Map<number, string>> {
		const needed = new Map<number, TermiusKey>();
		const consider = (auth: TermiusAuth): void => {
			const key = termiusKeyFor(auth);
			if (key) needed.set(key.id, key);
		};
		for (const host of chosen) {
			consider(host.auth);
			for (const hop of host.jumps) consider(hop.auth);
		}

		const keyIdByTermiusId = new Map<number, string>();
		for (const key of needed.values()) {
			const wanted = publicKeyId(key.publicKey);
			const same = savedKeys.find((stored) => wanted && publicKeyId(stored.publicKey) === wanted);
			if (same) {
				keyIdByTermiusId.set(key.id, same.id);
				continue;
			}
			try {
				const secret = secretOf({ dbName: 'keys', termiusId: key.id });
				const stored = await sshKeyImport({
					name: key.name,
					privateKey: secret?.privateKey ?? undefined,
					publicKey: key.publicKey ?? undefined,
					passphrase: secret?.passphrase ?? undefined
				});
				savedKeys = [...savedKeys, stored];
				keyIdByTermiusId.set(key.id, stored.id);
			} catch (err) {
				keyFailures = [...keyFailures, { name: key.name, error: String(err) }];
			}
		}
		return keyIdByTermiusId;
	}

	function authFor(auth: TermiusAuth, keyIds: Map<number, string>, secretOf: SecretOf): AuthMethod {
		if (auth.type === 'key') {
			const keyId = keyIds.get(auth.keyId);
			if (keyId) return { type: 'Key', key_id: keyId };
		}
		if (auth.type === 'none') return { type: 'Password' };
		return { type: 'Password', password: secretOf(auth.passwordFrom)?.password ?? undefined };
	}

	async function folderFor(
		eid: string | null,
		created: Map<string, string>,
		creating: Set<string>
	): Promise<string | null> {
		if (!keepFolders || !eid) return null;
		const known = created.get(eid);
		if (known) return known;
		if (creating.has(eid)) return null;
		const folder = folders.find((candidate) => candidate.eid === eid);
		if (!folder) return null;
		creating.add(eid);
		try {
			const parentId = folder.parentEid
				? await folderFor(folder.parentEid, created, creating)
				: null;
			const same = findTermiusFolder(folder.name, parentId, target, vaultFolders);
			let id = same?.id;
			if (!id) {
				const created = await sessionCreateFolder(folder.name, parentId, target);
				vaultFolders = [...vaultFolders, created];
				id = created.id;
			}
			created.set(eid, id);
			return id;
		} finally {
			creating.delete(eid);
		}
	}

	async function importSnippetList(): Promise<number> {
		let count = 0;
		const known = new Set(savedSnippets.map((snippet) => `${snippet.name}\t${snippet.command}`));
		for (const snippet of snippets) {
			const signature = `${snippet.name}\t${snippet.command}`;
			if (known.has(signature)) continue;
			try {
				await snippetCreate({
					name: snippet.name,
					command: snippet.command,
					description: null,
					tags: ['termius']
				});
				known.add(signature);
				count++;
			} catch {
				// A snippet that cannot be saved must not cost the hosts theirs.
			}
		}
		return count;
	}

	async function handleImport(): Promise<void> {
		if (!canImport || !imported) return;
		importing = true;
		error = undefined;
		keyFailures = [];
		hostFailures = [];

		const chosen = hosts.filter((host) => selected.has(host.id));
		let secrets: TermiusSecret[] = [];
		try {
			const needed = secretsNeeded(chosen);
			if (needed.length > 0) secrets = await termiusSecrets(needed);
		} catch (err) {
			error = String(err);
			importing = false;
			return;
		}
		const secretOf: SecretOf = (row) =>
			secrets.find((s) => s.dbName === row?.dbName && s.termiusId === row.termiusId);
		const keyIds = await importNeededKeys(chosen, secretOf);
		const created = new Map<string, string>();
		const creating = new Set<string>();
		const failures: { name: string; error: string }[] = [];
		let hostCount = 0;

		for (const host of chosen) {
			try {
				const folderId = await folderFor(host.folderEid, created, creating);
				const jumpChain: JumpHostConfig[] | null =
					host.jumps.length > 0
						? host.jumps.map((hop) => ({
								host: hop.host,
								port: hop.port,
								username: hop.username,
								auth_method: authFor(hop.auth, keyIds, secretOf)
							}))
						: null;
				const sshLines = termiusSshLines(host);
				const sshOptions: SshOptions | null = sshLines.length > 0 ? { lines: sshLines } : null;

				await sessionCreate({
					name: host.name,
					host: host.host,
					port: host.port,
					username: host.username,
					authMethod: authFor(host.auth, keyIds, secretOf),
					folderId,
					vaultId: target,
					tags: ['termius', ...host.tags.filter((tag) => tag !== 'termius')],
					jumpChain,
					sshOptions,
					detectedOs: host.os
				});
				hostCount++;
			} catch (err) {
				failures.push({ name: host.name, error: String(err) });
			}
		}

		let snippetCount = 0;
		if (importSnippets && snippets.length > 0) {
			snippetCount = await importSnippetList();
		}

		hostFailures = failures;
		if (hostCount > 0 || snippetCount > 0) {
			addToast(
				t('session.termius_import_done', {
					hosts: String(hostCount),
					keys: String(keyIds.size),
					snippets: String(snippetCount)
				}),
				'success'
			);
			onsave?.();
		}

		if (failures.length === 0 && keyFailures.length === 0) {
			importing = false;
			close();
			return;
		}
		// What failed stays on screen; what was saved now reads as already saved.
		try {
			existingSessions = await sessionList();
			vaultFolders = await sessionListFolders();
		} catch {
			// The next open reloads them.
		}
		selected = new Set(
			hosts
				.filter(
					(host) =>
						selected.has(host.id) && !findExistingTermiusHost(host, existingSessions)
				)
				.map((host) => host.id)
		);
		importing = false;
	}

	function close(): void {
		if (importing) return;
		open = false;
		loading = false;
		error = undefined;
		imported = null;
		selected = new Set();
		filter = '';
		keyFailures = [];
		hostFailures = [];
	}
</script>

<Modal {open} onclose={close} title={t('session.import_termius')} maxWidth="680px">
	<div class="import-content">
		<p class="import-desc">{t('session.termius_import_desc')}</p>

		{#if loading}
			<div class="import-loading">
				<span class="spinner"></span>
				<span>{t('session.termius_reading')}</span>
			</div>
		{:else if error && !imported}
			<div class="import-error" role="alert">{error}</div>
			<div class="retry-row">
				<button class="link-btn" type="button" onclick={() => void load()} disabled={busy}>
					{t('session.termius_retry')}
				</button>
			</div>
		{:else if imported}
			<div class="source-row">
				<span class="source">{t('session.termius_source', { path: imported.source })}</span>
				<button class="link-btn" type="button" onclick={() => void load()} disabled={busy}>
					{t('session.termius_refresh')}
				</button>
			</div>

			<div class="summary">
				<span>{t('session.termius_found', {
					hosts: String(hosts.length),
					keys: String(keys.length),
					folders: String(folders.length)
				})}</span>
				{#if imported.portForwardingRules > 0}
					<span class="muted">
						{t('session.termius_pf_skipped', { count: String(imported.portForwardingRules) })}
					</span>
				{/if}
			</div>

			{#if error}
				<div class="import-error" role="alert">{error}</div>
			{/if}
			{#if imported.unreadable > 0}
				<div class="import-error" role="alert">
					{t('session.termius_unreadable', { count: String(imported.unreadable) })}
				</div>
			{/if}
			{#if keyFailures.length > 0}
				<div class="import-error" role="alert">
					<strong>{t('session.termius_keys_failed', { count: String(keyFailures.length) })}</strong>
					<ul>
						{#each keyFailures as failure, i (i)}<li>{failure.name}: {failure.error}</li>{/each}
					</ul>
				</div>
			{/if}
			{#if hostFailures.length > 0}
				<div class="import-error" role="alert">
					<strong>{t('session.termius_failed', { count: String(hostFailures.length) })}</strong>
					<ul>
						{#each hostFailures as failure, i (i)}<li>{failure.name}: {failure.error}</li>{/each}
					</ul>
				</div>
			{/if}

			<input
				class="tool-input filter-input"
				type="search"
				placeholder={t('session.import_filter')}
				aria-label={t('session.import_filter')}
				bind:value={filter}
				disabled={busy}
			/>

			<div class="select-actions">
				<button
					class="select-btn"
					type="button"
					onclick={() => (selected = new Set(selectableHosts.map((host) => host.id)))}
					disabled={busy}
				>
					{t('session.import_select_all')}
				</button>
				<button class="select-btn" type="button" onclick={() => (selected = new Set())} disabled={busy}>
					{t('session.import_deselect_all')}
				</button>
				<span class="count">{t('session.selected_n', { count: String(selectedCount) })}</span>
			</div>

			<div class="options">
				<label class="option">
					<input type="checkbox" bind:checked={keepFolders} disabled={busy} />
					<span>{t('session.termius_keep_folders')}</span>
				</label>
				{#if snippets.length > 0}
					<label class="option">
						<input type="checkbox" bind:checked={importSnippets} disabled={busy} />
						<span>{t('session.termius_import_snippets', { count: String(snippets.length) })}</span>
					</label>
				{/if}
			</div>

			{#if hasSshOptions}
				<p class="hint">{t('session.termius_ssh_options')}</p>
			{/if}

			{#if hosts.length === 0}
				<p class="import-empty">{t('session.import_no_hosts')}</p>
			{:else}
				<div class="host-list">
					{#each shownHosts as host (host.id)}
						{@const saved = isSaved(host)}
						<label class="host-row" class:disabled={saved || host.missingJump} class:on={selected.has(host.id)}>
							<input
								class="host-check"
								type="checkbox"
								checked={selected.has(host.id)}
								disabled={saved || host.missingJump || busy}
								onchange={() => toggle(host.id)}
							/>
							<span class="host-info">
								<span class="host-name-row">
									<span class="host-name">{host.name}</span>
									{#if saved}<span class="badge-imported">{t('session.import_already_exists')}</span>{/if}
									<span class="auth-badge" class:key={host.auth.type === 'key'}>
										{authLabel(host)}
									</span>
								</span>
								<span class="host-detail">
									{host.username ? `${host.username}@` : ''}{host.host}:{host.port}
									{#if host.folderEid}
										<span class="folder"> · {termiusFolderPath(host.folderEid, folders)}</span>
									{/if}
									{#if host.jumps.length > 0}
										<span class="jumps">
											{t('session.termius_jumps', {
												chain: host.jumps.map((hop) => hop.host).join(' → ')
											})}
										</span>
									{/if}
								</span>
								{#if host.missingJump}
									<span class="host-problem">{t('session.termius_jump_missing')}</span>
								{/if}
								{#if host.skippedEnv.length > 0}
									<span class="host-problem">
										{t('session.termius_env_skipped', { names: host.skippedEnv.join(', ') })}
									</span>
								{/if}
								{#if host.tags.length > 0}
									<span class="tags">
										{#each host.tags as tag (tag)}<span class="tag">{tag}</span>{/each}
									</span>
								{/if}
							</span>
						</label>
					{/each}
				</div>
			{/if}

			{#if keyFailures.length > 0}
				<p class="hint">{t('session.termius_key_fallback')}</p>
			{/if}
		{/if}
	</div>

	{#snippet actions()}
		<Button variant="secondary" onclick={close} disabled={importing}>{t('common.cancel')}</Button>
		<Button variant="primary" onclick={handleImport} disabled={!canImport}>
			{#if importing}<span class="spinner"></span>{/if}
			{t('session.import_selected', { count: String(selectedCount) })}
		</Button>
	{/snippet}
</Modal>

<style>
	.import-content {
		display: flex;
		flex-direction: column;
		gap: 12px;
		min-width: 0;
	}

	.import-desc {
		margin: 0;
		font-size: 0.8125rem;
		line-height: 1.45;
		color: var(--color-text-secondary);
	}

	.import-loading {
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 8px;
		padding: 28px 0;
		font-size: 0.8125rem;
		color: var(--color-text-secondary);
	}

	.import-error {
		padding: 8px 12px;
		font-size: 0.75rem;
		color: var(--color-danger);
		background-color: color-mix(in srgb, var(--color-danger) 8%, transparent);
		border: 1px solid color-mix(in srgb, var(--color-danger) 20%, transparent);
		border-radius: var(--radius-btn);
		overflow-wrap: anywhere;
		white-space: pre-wrap;
	}

	.host-problem {
		font-size: 0.6875rem;
		color: var(--color-warning);
	}

	.import-error ul {
		margin: 4px 0 0;
		padding-left: 16px;
	}

	.import-empty {
		margin: 0;
		padding: 24px 0;
		font-size: 0.8125rem;
		color: var(--color-text-secondary);
		text-align: center;
	}

	.retry-row {
		display: flex;
		justify-content: flex-end;
	}

	.link-btn {
		padding: 0;
		font: inherit;
		font-size: 0.6875rem;
		color: var(--color-accent);
		background: none;
		border: none;
		cursor: pointer;
	}

	.source-row {
		display: flex;
		align-items: baseline;
		gap: 10px;
		min-width: 0;
	}

	.source {
		flex: 1;
		min-width: 0;
		font-family: var(--font-mono);
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}

	.summary {
		display: flex;
		flex-wrap: wrap;
		gap: 6px 12px;
		font-size: 0.75rem;
		color: var(--color-text-secondary);
	}

	.summary .muted {
		color: var(--color-text-secondary);
		opacity: 0.8;
	}

	.tool-input {
		box-sizing: border-box;
		width: 100%;
		padding: 6px 8px;
		border-radius: 6px;
		border: 1px solid var(--color-border);
		background: var(--color-bg-secondary);
		color: var(--color-text-primary);
		font: inherit;
		font-size: 0.8125rem;
	}

	.select-actions {
		display: flex;
		align-items: center;
		gap: 6px;
	}

	.select-btn {
		padding: 4px 10px;
		font-family: var(--font-sans);
		font-size: 0.6875rem;
		font-weight: 500;
		color: var(--color-text-secondary);
		background: transparent;
		border: 1px solid var(--color-border);
		border-radius: 4px;
		cursor: pointer;
	}

	.select-btn:hover:not(:disabled) {
		background-color: var(--color-surface-hover);
		color: var(--color-text-primary);
	}

	.select-btn:disabled {
		opacity: 0.4;
		cursor: not-allowed;
	}

	.count {
		margin-left: auto;
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
	}

	.options {
		display: flex;
		flex-wrap: wrap;
		gap: 8px 16px;
	}

	.option {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 0.75rem;
		color: var(--color-text-secondary);
		cursor: pointer;
	}

	.option input {
		accent-color: var(--color-accent);
	}

	.host-list {
		display: flex;
		flex-direction: column;
		gap: 2px;
		max-height: 340px;
		overflow: auto;
	}

	.host-row {
		display: flex;
		align-items: flex-start;
		gap: 10px;
		padding: 8px 10px;
		border-radius: 6px;
		cursor: pointer;
		min-width: 0;
	}

	.host-row:hover:not(.disabled) {
		background-color: var(--color-surface-hover);
	}

	.host-row.disabled {
		opacity: 0.55;
	}

	.host-row.on {
		background-color: color-mix(in srgb, var(--color-accent) 6%, transparent);
	}

	.host-check {
		width: 14px;
		height: 14px;
		margin-top: 2px;
		accent-color: var(--color-accent);
		flex-shrink: 0;
	}

	.host-info {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-width: 0;
	}

	.host-name-row {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px;
	}

	.host-name {
		font-size: 0.8125rem;
		font-weight: 600;
		color: var(--color-text-primary);
	}

	.badge-imported {
		padding: 1px 6px;
		font-size: 0.5625rem;
		font-weight: 500;
		color: var(--color-text-secondary);
		background-color: var(--color-surface-hover);
		border-radius: 3px;
		text-transform: uppercase;
		letter-spacing: 0.03em;
	}

	.auth-badge {
		padding: 1px 6px;
		font-size: 0.5625rem;
		font-weight: 500;
		color: var(--color-text-secondary);
		border: 1px solid var(--color-border);
		border-radius: 3px;
	}

	.auth-badge.key {
		color: var(--color-accent);
		border-color: color-mix(in srgb, var(--color-accent) 35%, transparent);
	}

	.host-detail {
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
		font-family: var(--font-mono);
		overflow-wrap: anywhere;
	}

	.host-detail .folder {
		font-family: var(--font-sans);
		opacity: 0.85;
	}

	.jumps {
		display: block;
		margin-top: 2px;
		font-family: var(--font-sans);
		font-style: italic;
		color: var(--color-accent);
	}

	.tags {
		display: flex;
		flex-wrap: wrap;
		gap: 4px;
		margin-top: 2px;
	}

	.tag {
		padding: 0 5px;
		font-size: 0.5625rem;
		color: var(--color-text-secondary);
		background-color: var(--color-surface-hover);
		border-radius: 3px;
	}

	.hint {
		margin: 0;
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
	}

	.spinner {
		display: inline-block;
		width: 14px;
		height: 14px;
		border: 2px solid var(--color-border);
		border-top-color: var(--color-accent);
		border-radius: 50%;
		animation: spin 0.6s linear infinite;
	}

	@keyframes spin {
		to {
			transform: rotate(360deg);
		}
	}

	@media (max-width: 700px) {
		.host-list {
			max-height: none;
		}
	}
</style>
