<script lang="ts">
	/**
	 * Settings → Password managers → Bitwarden / Vaultwarden, one card for
	 * each of the two providers:
	 *
	 * - `bitwarden`: Reach's own client of the Bitwarden server API.
	 * - `bitwarden_cli`: Reach runs the official Bitwarden CLI (`bw`).
	 *
	 * Both log in with the personal API key and open the vault with the
	 * master password. Vaultwarden has the same API, so only the server URL
	 * is different. The CLI card also has the `bw` status and path.
	 *
	 * The client_secret and a stored master password are write-only: this
	 * section shows whether one is saved, takes a new one, or removes it.
	 * With "Ask when needed" the master password is asked for when a sign-in
	 * needs it (PassphrasePrompt) and kept in memory only.
	 *
	 * The section has its own form and Save. A save sends the settings of
	 * every other provider as they are stored, so it never changes them. The parent
	 * mounts this section only while the vault is open.
	 */
	import { untrack } from 'svelte';
	import { open as openDialog } from '@tauri-apps/plugin-dialog';
	import { openUrl } from '@tauri-apps/plugin-opener';
	import Input from '#lib/components/shared/Input.svelte';
	import Button from '#lib/components/shared/Button.svelte';
	import {
		configInputFromView,
		pwmanagerForgetPassphrase,
		pwmanagerGetConfig,
		pwmanagerSaveConfig,
		pwmanagerTest,
		REMEMBER_CHOICES,
		REMEMBER_DEFAULT,
		type BitwardenProviderId,
		type PassboltPassphraseMode,
		type PasswordManagersConfigInput,
		type PasswordManagersView,
		type TestResult
	} from '#lib/ipc/pwmanager.js';
	import { pwManagerProviders, pwManagersLoaded, refreshPwManagers, rememberLabel } from '#lib/state/pwmanager.svelte.js';
	import { addToast } from '#lib/state/toasts.svelte.js';
	import { t } from '#lib/state/i18n.svelte.js';
	import { isLocked } from '#lib/state/vault.svelte.js';

	interface Props {
		/** Which of the two Bitwarden providers this card sets up. */
		provider: BitwardenProviderId;
		view: PasswordManagersView;
		enabled: boolean;
		/** A save changed what is stored. */
		onsaved: (view: PasswordManagersView) => void;
	}

	let { provider, view, enabled, onsaved }: Props = $props();

	// Fixed for the card's life: the parent mounts one card per provider.
	const PROVIDER = untrack(() => provider);
	const CLI = PROVIDER === 'bitwarden_cli';
	const ID = `bw-${PROVIDER}`;
	const DOWNLOAD_URL = 'https://bitwarden.com/download/#downloads-command-line-interface';
	const SERVER_PRESETS = ['https://vault.bitwarden.com', 'https://vault.bitwarden.eu'];
	const TIMEOUT_MIN = 10;
	const TIMEOUT_MAX = 300;
	const TIMEOUT_DEFAULT = 60;

	let busy = $state(false);
	let checking = $state(false);
	let testing = $state(false);
	let forgetting = $state(false);
	let testResult = $state<TestResult | null>(null);
	let testError = $state<string | null>(null);
	let saveError = $state<string | null>(null);

	// The form: non-secret settings, as edited. Filled once when mounted and
	// after each save of this section.
	let cliPath = $state('');
	let serverUrl = $state('');
	let clientId = $state('');
	let timeoutStr = $state(String(TIMEOUT_DEFAULT));
	let passwordMode = $state<PassboltPassphraseMode>('ask');
	let rememberSecs = $state<number>(REMEMBER_DEFAULT);

	// New secrets, sent once on Save and then forgotten.
	let clientSecret = $state('');
	let masterPassword = $state('');

	// Once, when mounted: later changes to `view` come from saves and must
	// not reset what is being edited here.
	untrack(() => fill(view));

	let bw = $derived(view[PROVIDER]);
	let status = $derived(pwManagerProviders().find((p) => p.id === PROVIDER) ?? null);
	let asking = $derived(passwordMode === 'ask');

	let timeoutSecs = $derived.by(() => {
		const n = parseInt(timeoutStr, 10);
		if (!Number.isFinite(n)) return TIMEOUT_DEFAULT;
		return Math.min(TIMEOUT_MAX, Math.max(TIMEOUT_MIN, n));
	});

	let serverError = $derived(
		serverUrl.trim() !== '' && !/^https:\/\/[^\s/@]+/i.test(serverUrl.trim()) ? t('pwmanager.server_https') : null
	);
	let clientIdError = $derived(
		clientId.trim() !== '' && !/^user\.[0-9a-f-]{36}$/i.test(clientId.trim()) ? t('pwmanager.bw_client_id_error') : null
	);
	let formError = $derived(serverError ?? clientIdError);

	let rememberOptions = $derived(
		(REMEMBER_CHOICES as readonly number[]).includes(rememberSecs)
			? [...REMEMBER_CHOICES]
			: [...REMEMBER_CHOICES, rememberSecs].sort((a, b) => a - b)
	);

	let pendingSecrets = $derived(clientSecret.trim() !== '' || (!asking && masterPassword !== ''));

	let dirty = $derived(
		pendingSecrets ||
			(CLI && (cliPath.trim() || null) !== (bw.cli_path?.trim() || null)) ||
			serverUrl.trim() !== bw.server_url ||
			clientId.trim() !== bw.client_id ||
			timeoutSecs !== bw.timeout_secs ||
			passwordMode !== bw.password_mode ||
			rememberSecs !== bw.password_remember_secs
	);

	function fill(v: PasswordManagersView): void {
		const b = v[PROVIDER];
		cliPath = b.cli_path ?? '';
		serverUrl = b.server_url;
		clientId = b.client_id;
		timeoutStr = String(b.timeout_secs || TIMEOUT_DEFAULT);
		passwordMode = b.password_mode;
		rememberSecs = b.password_remember_secs;
	}

	function forgetSecrets(): void {
		clientSecret = '';
		masterPassword = '';
	}

	async function checkStatus(): Promise<void> {
		checking = true;
		try {
			await refreshPwManagers();
		} finally {
			checking = false;
		}
	}

	/** Whether a master password is in memory now: it changes behind this page's back. */
	async function refreshCached(): Promise<void> {
		try {
			const fresh = await pwmanagerGetConfig();
			onsaved({ ...view, [PROVIDER]: { ...view[PROVIDER], password_cached: fresh[PROVIDER].password_cached } });
		} catch {
			// Shown as it was.
		}
	}

	async function forgetNow(): Promise<void> {
		forgetting = true;
		try {
			await pwmanagerForgetPassphrase();
			addToast(t('pwmanager.passphrase_forgotten'), 'success');
		} catch (e) {
			saveError = String(e);
		} finally {
			forgetting = false;
			await refreshCached();
		}
	}

	async function send(input: PasswordManagersConfigInput): Promise<boolean> {
		if (isLocked()) return false;
		busy = true;
		saveError = null;
		try {
			const saved = await pwmanagerSaveConfig(input);
			onsaved(saved);
			testResult = null;
			testError = null;
			await checkStatus();
			return true;
		} catch (e) {
			saveError = String(e);
			return false;
		} finally {
			busy = false;
		}
	}

	async function removeSecret(which: 'client_secret' | 'master_password'): Promise<void> {
		const input = configInputFromView(view);
		if (which === 'client_secret') input[PROVIDER].clear_client_secret = true;
		else input[PROVIDER].clear_master_password = true;
		if (await send(input)) addToast(t('pwmanager.secret_removed'), 'success');
	}

	async function save(): Promise<boolean> {
		if (formError) return false;
		const input = configInputFromView(view);
		input[PROVIDER] = {
			cli_path: CLI ? cliPath.trim() || null : null,
			server_url: serverUrl.trim(),
			client_id: clientId.trim(),
			timeout_secs: timeoutSecs,
			password_mode: passwordMode,
			password_remember_secs: rememberSecs,
			client_secret: clientSecret.trim() || null,
			// Asked for: never sent, and the backend removes a stored one.
			master_password: !asking && masterPassword ? masterPassword : null
		};
		if (!(await send(input))) return false;
		forgetSecrets();
		return true;
	}

	// Fill the form from what was stored, after this section saved.
	async function handleSave(): Promise<void> {
		if (await save()) {
			fill(view);
			addToast(t('pwmanager.saved'), 'success');
		}
	}

	/** Test what is saved; unsaved changes are saved first, since that is what is meant. */
	async function test(): Promise<void> {
		if (dirty) {
			if (!(await save())) return;
			fill(view);
		}
		testing = true;
		testResult = null;
		testError = null;
		try {
			testResult = await pwmanagerTest(PROVIDER);
		} catch (e) {
			testError = String(e);
		} finally {
			testing = false;
		}
		await refreshCached();
	}

	async function browseCli(): Promise<void> {
		try {
			const picked = await openDialog({ multiple: false, directory: false, title: t('pwmanager.bw_cli_path_pick') });
			if (typeof picked === 'string') cliPath = picked;
		} catch {
			// Cancelled.
		}
	}
</script>

<div class="section provider" class:dimmed={!enabled}>
	<h3 class="section-title">{CLI ? t('pwmanager.bw_title') : t('pwmanager.bw_native_title')}</h3>

	{#if !CLI}
		<p class="hint">{t('pwmanager.bw_native_intro')}</p>
		{#if enabled && status && !status.configured}
			<p class="hint warn">{t('pwmanager.not_configured')}</p>
		{/if}
	{:else}
		<div class="setting-row">
			<div class="setting-info">
				<span class="setting-label">{t('pwmanager.bw_cli')}</span>
				{#if checking && !pwManagersLoaded()}
					<span class="setting-description">{t('pwmanager.checking')}</span>
				{:else if status?.available}
					<span class="setting-description">
						{status.version ? t('pwmanager.cli_found_version', { version: status.version }) : t('pwmanager.cli_found')}
					</span>
					{#if enabled && !status.configured}
						<span class="setting-description warn">{t('pwmanager.not_configured')}</span>
					{/if}
				{:else}
					<span class="setting-description warn">{status?.detail || t('pwmanager.cli_missing')}</span>
				{/if}
			</div>
			<Button variant="secondary" size="sm" onclick={() => void checkStatus()} disabled={checking}>
				{checking ? t('pwmanager.checking') : t('pwmanager.check_again')}
			</Button>
		</div>

		{#if pwManagersLoaded() && !status?.available}
			<div class="install">
				<span class="setting-description">{t('pwmanager.bw_install_hint')}</span>
				<code class="cmd">brew install bitwarden-cli</code>
				<div>
					<Button variant="ghost" size="sm" onclick={() => void openUrl(DOWNLOAD_URL)}>{t('pwmanager.bw_open_download')}</Button>
				</div>
			</div>
		{/if}

		<div class="field-row">
			<div class="grow">
				<Input label={t('pwmanager.cli_path')} bind:value={cliPath} placeholder="bw" disabled={busy} />
			</div>
			<Button variant="secondary" size="sm" onclick={browseCli} disabled={busy}>{t('pwmanager.browse')}</Button>
		</div>
		<p class="hint">{t('pwmanager.bw_cli_path_hint')}</p>
	{/if}

	<div>
		<Input label={t('pwmanager.bw_server')} bind:value={serverUrl} placeholder="https://vault.bitwarden.com" disabled={busy} />
		{#if serverError}
			<p class="hint error">{serverError}</p>
		{/if}
	</div>
	<div class="presets">
		{#each SERVER_PRESETS as url (url)}
			<button type="button" class="link-btn" onclick={() => (serverUrl = url)} disabled={busy}>{url.replace('https://', '')}</button>
		{/each}
	</div>
	<p class="hint">{t('pwmanager.bw_server_hint')}</p>

	<div>
		<Input label={t('pwmanager.bw_client_id')} bind:value={clientId} placeholder="user.xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" disabled={busy} />
		{#if clientIdError}
			<p class="hint error">{clientIdError}</p>
		{/if}
	</div>

	<div class="secret">
		<div class="secret-head">
			<span class="secret-label">{t('pwmanager.bw_client_secret')}</span>
			<span class="badge" class:saved={bw.has_client_secret}>
				{bw.has_client_secret ? t('pwmanager.saved_state') : t('pwmanager.not_set')}
			</span>
			{#if bw.has_client_secret}
				<button type="button" class="link-btn danger" onclick={() => void removeSecret('client_secret')} disabled={busy}>{t('pwmanager.remove')}</button>
			{/if}
		</div>
		<Input
			label={bw.has_client_secret ? t('pwmanager.bw_client_secret_replace') : t('pwmanager.bw_client_secret')}
			type="password"
			bind:value={clientSecret}
			disabled={busy}
		/>
		<p class="hint">{t('pwmanager.bw_api_key_hint')}</p>
	</div>

	<div class="group" role="radiogroup" aria-label={t('pwmanager.bw_password_mode')}>
		<span class="group-label">{t('pwmanager.bw_password_mode')}</span>
		<div class="segmented">
			<button type="button" role="radio" aria-checked={asking} class:active={asking} disabled={busy} onclick={() => (passwordMode = 'ask')}>
				{t('pwmanager.passphrase_mode_ask')}
			</button>
			<button type="button" role="radio" aria-checked={!asking} class:active={!asking} disabled={busy} onclick={() => (passwordMode = 'stored')}>
				{t('pwmanager.passphrase_mode_stored')}
			</button>
		</div>
		<p class="hint">
			{asking
				? CLI
					? t('pwmanager.bw_password_mode_ask_desc')
					: t('pwmanager.bw_native_password_mode_ask_desc')
				: t('pwmanager.bw_password_mode_stored_desc')}
		</p>
		{#if asking && bw.has_master_password}
			<p class="hint warn" role="note">{t('pwmanager.bw_password_mode_ask_removes')}</p>
		{/if}
	</div>

	{#if asking}
		<div class="secret">
			<label class="secret-label" for="{ID}-remember">{t('pwmanager.remember')}</label>
			<div class="field-row">
				<select id="{ID}-remember" class="select" bind:value={rememberSecs} disabled={busy}>
					{#each rememberOptions as secs (secs)}
						<option value={secs}>{rememberLabel(secs)}</option>
					{/each}
				</select>
				<Button variant="secondary" size="sm" onclick={() => void forgetNow()} disabled={busy || forgetting || !bw.password_cached}>
					{t('pwmanager.forget_now')}
				</Button>
			</div>
			<p class="hint">{bw.password_cached ? t('pwmanager.bw_password_in_memory') : t('pwmanager.bw_password_not_in_memory')}</p>
		</div>
	{:else}
		<div class="secret">
			<div class="secret-head">
				<span class="secret-label">{t('pwmanager.bw_master_password')}</span>
				<span class="badge" class:saved={bw.has_master_password}>
					{bw.has_master_password ? t('pwmanager.saved_state') : t('pwmanager.not_set')}
				</span>
				{#if bw.has_master_password}
					<button type="button" class="link-btn danger" onclick={() => void removeSecret('master_password')} disabled={busy}>{t('pwmanager.remove')}</button>
				{/if}
			</div>
			<Input
				label={bw.has_master_password ? t('pwmanager.bw_master_password_replace') : t('pwmanager.bw_master_password')}
				type="password"
				bind:value={masterPassword}
				disabled={busy}
			/>
		</div>
	{/if}

	<div class="timeout">
		<Input label={t('pwmanager.timeout')} type="number" bind:value={timeoutStr} placeholder={String(TIMEOUT_DEFAULT)} disabled={busy} />
	</div>
	<p class="hint">{t('pwmanager.timeout_hint', { min: String(TIMEOUT_MIN), max: String(TIMEOUT_MAX) })}</p>

	{#if saveError}
		<div class="form-error" role="alert">{saveError}</div>
	{/if}

	{#if testResult || testError}
		<div class="test" class:ok={testResult?.ok} role="status">
			{#if testResult?.ok}
				{t('pwmanager.test_ok', { count: String(testResult.entries) })}
			{:else}
				{testResult?.message || testError}
			{/if}
		</div>
	{/if}

	<div class="action-row">
		{#if !enabled}
			<span class="hint">{t('pwmanager.test_needs_enable')}</span>
		{/if}
		<Button variant="secondary" size="sm" onclick={() => void test()} disabled={!enabled || busy || testing || !!formError}>
			{testing ? t('pwmanager.testing') : t('pwmanager.test')}
		</Button>
		<Button variant="primary" size="sm" onclick={() => void handleSave()} disabled={!dirty || busy || !!formError}>
			{busy ? t('pwmanager.saving') : t('pwmanager.save')}
		</Button>
	</div>

	<p class="note">{CLI ? t('pwmanager.bw_note') : t('pwmanager.bw_native_note')}</p>
</div>

<style>
	.provider {
		padding-top: 12px;
		transition: opacity var(--duration-default) var(--ease-default);
	}

	/* Off: still editable, so it can be set up before it is switched on. */
	.provider.dimmed {
		opacity: 0.7;
	}

	.setting-description.warn {
		color: var(--color-warning);
	}

	.install {
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 10px 12px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-btn);
		background: var(--color-surface-hover);
	}

	.cmd {
		align-self: flex-start;
		padding: 3px 8px;
		font-family: var(--font-mono);
		font-size: 0.75rem;
		color: var(--color-text-primary);
		background: var(--color-bg-primary);
		border-radius: 4px;
		user-select: all;
	}

	.field-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px;
	}

	.field-row > .select {
		max-width: 100%;
	}

	.grow {
		flex: 1;
		min-width: 0;
	}

	.presets {
		display: flex;
		flex-wrap: wrap;
		gap: 4px;
		margin-top: -6px;
	}

	.presets .link-btn {
		margin-left: 0;
		font-family: var(--font-mono);
	}

	.hint {
		margin: -6px 0 0;
		font-size: 0.6875rem;
		line-height: 1.45;
		color: var(--color-text-secondary);
	}

	.hint.error {
		margin-top: 4px;
		color: var(--color-danger);
	}

	.hint.warn {
		color: var(--color-warning);
	}

	.action-row .hint {
		margin: 0 auto 0 0;
	}

	.group {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.group .hint {
		margin: 0;
	}

	.group-label,
	.secret-label {
		font-size: 0.6875rem;
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.05em;
		color: var(--color-text-secondary);
	}

	.segmented {
		display: flex;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-btn);
		overflow: hidden;
	}

	.segmented button {
		flex: 1;
		padding: 7px 12px;
		font-family: var(--font-sans);
		font-size: 0.8125rem;
		font-weight: 500;
		border: none;
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		transition:
			background-color var(--duration-default) var(--ease-default),
			color var(--duration-default) var(--ease-default);
	}

	.segmented button + button {
		border-left: 1px solid var(--color-border);
	}

	.segmented button:hover:not(:disabled):not(.active) {
		background-color: var(--color-surface-hover);
	}

	.segmented button.active {
		background-color: var(--color-accent);
		color: #fff;
	}

	.segmented button:disabled {
		opacity: 0.4;
		cursor: not-allowed;
	}

	.secret {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.secret .hint {
		margin: 0;
	}

	.secret-head {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	.badge {
		padding: 1px 8px;
		font-size: 0.6875rem;
		font-weight: 500;
		border-radius: 999px;
		background: var(--color-surface-active);
		color: var(--color-text-secondary);
	}

	.badge.saved {
		background: color-mix(in srgb, var(--color-success) 15%, transparent);
		color: var(--color-success);
	}

	.link-btn {
		margin-left: auto;
		padding: 2px 6px;
		font-family: var(--font-sans);
		font-size: 0.6875rem;
		color: var(--color-accent);
		background: transparent;
		border: none;
		border-radius: 4px;
		cursor: pointer;
	}

	.link-btn.danger {
		color: var(--color-danger);
	}

	.link-btn:hover:not(:disabled) {
		background: var(--color-surface-hover);
	}

	.link-btn:disabled {
		opacity: 0.4;
		cursor: not-allowed;
	}

	.timeout {
		width: 180px;
	}

	.select {
		min-width: 180px;
		padding: 7px 10px;
		border-radius: var(--radius-btn);
		border: 1px solid var(--color-border);
		background: var(--color-bg-primary);
		color: var(--color-text-primary);
		font-family: inherit;
		font-size: 0.8125rem;
	}

	.select:focus {
		outline: none;
		border-color: var(--color-accent);
	}

	.select:disabled {
		opacity: 0.4;
		cursor: not-allowed;
	}

	.form-error {
		padding: 8px 10px;
		font-size: 0.75rem;
		color: var(--color-danger);
		background: color-mix(in srgb, var(--color-danger) 10%, transparent);
		border-radius: var(--radius-btn);
		word-break: break-word;
	}

	.test {
		padding: 8px 10px;
		font-size: 0.75rem;
		border-radius: var(--radius-btn);
		background: color-mix(in srgb, var(--color-danger) 12%, transparent);
		color: var(--color-danger);
		word-break: break-word;
	}

	.test.ok {
		background: color-mix(in srgb, var(--color-success) 12%, transparent);
		color: var(--color-success);
	}

	.note {
		margin: 4px 0 0;
		padding: 10px 12px;
		font-size: 0.6875rem;
		line-height: 1.5;
		color: var(--color-text-secondary);
		border-left: 2px solid var(--color-accent);
		background: var(--color-surface-hover);
		border-radius: 0 var(--radius-btn) var(--radius-btn) 0;
	}
</style>
