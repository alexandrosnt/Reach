<script lang="ts">
	import { untrack } from 'svelte';
	import Modal from '#lib/components/shared/Modal.svelte';
	import Button from '#lib/components/shared/Button.svelte';
	import Input from '#lib/components/shared/Input.svelte';
	import KeyPathInput from '#lib/components/sessions/KeyPathInput.svelte';
	import KeyPicker from '#lib/components/sessions/KeyPicker.svelte';
	import ConnectSteps from '#lib/components/sessions/ConnectSteps.svelte';
	import { sshConnect, sshCancelConnect, sshDisconnect, type JumpHostConnectParams } from '#lib/ipc/ssh.js';
	import { createTab } from '#lib/state/tabs.svelte.js';
	import { getSettings, sessionLogConfig } from '#lib/state/settings.svelte.js';
	import { t } from '#lib/state/i18n.svelte.js';

	/** What the sessions search field parsed out of `user@host:port`. */
	export interface QuickConnectPrefill {
		host: string;
		username?: string;
		port?: number;
	}

	interface Props {
		open: boolean;
		prefill?: QuickConnectPrefill | null;
	}

	let { open = $bindable(), prefill = null }: Props = $props();

	let host = $state('');
	let portStr = $state('22');
	let username = $state('root');
	let authMethod = $state<'password' | 'key'>('password');
	let password = $state('');
	let keyPath = $state('');
	let keyId = $state('');
	let keyPassphrase = $state('');
	let shell = $state('');
	let jumpEnabled = $state(false);
	let jumpHost = $state('');
	let jumpPortStr = $state('22');
	let jumpUsername = $state('root');
	let jumpAuthMethod = $state<'password' | 'key'>('password');
	let jumpPassword = $state('');
	let jumpKeyPath = $state('');
	let jumpKeyPassphrase = $state('');
	let proxyEnabled = $state(false);
	let proxyType = $state<'socks5' | 'socks4' | 'http'>('socks5');
	let proxyHost = $state('127.0.0.1');
	let proxyPort = $state('9050');
	let proxyUsername = $state('');
	let proxyPassword = $state('');
	let connecting = $state(false);
	let error = $state<string | undefined>();
	/** The connection being made, for its steps (ConnectSteps). */
	let attemptId = $state<string | undefined>();
	/** The attempt Cancel called off, which must not open a tab if it finishes anyway. */
	let cancelledId: string | undefined;

	let port = $derived(parseInt(portStr, 10) || 22);

	// Opening with an address already typed elsewhere: take it, leave the rest.
	$effect(() => {
		if (!open || !prefill) return;
		const p = prefill;
		untrack(() => {
			host = p.host;
			if (p.username) username = p.username;
			if (p.port) portStr = String(p.port);
		});
	});
	let canConnect = $derived(host.trim().length > 0 && username.trim().length > 0 && !connecting);

	async function handleConnect(): Promise<void> {
		if (!canConnect) return;
		connecting = true;
		error = undefined;

		const id = crypto.randomUUID();
		attemptId = id;

		try {
			const jumpChain: JumpHostConnectParams[] | undefined = jumpEnabled && jumpHost.trim()
				? [{
					host: jumpHost.trim(),
					port: parseInt(jumpPortStr, 10) || 22,
					username: jumpUsername.trim(),
					authMethod: jumpAuthMethod,
					password: jumpAuthMethod === 'password' ? jumpPassword : undefined,
					keyPath: jumpAuthMethod === 'key' ? jumpKeyPath : undefined,
					keyPassphrase: jumpAuthMethod === 'key' && jumpKeyPassphrase ? jumpKeyPassphrase : undefined,
				}]
				: undefined;

			const connectParams = {
				id,
				host: host.trim(),
				port,
				username: username.trim(),
				authMethod,
				password: authMethod === 'password' ? password : undefined,
				keyPath: authMethod === 'key' && !keyId ? keyPath.trim() : undefined,
				keyId: authMethod === 'key' && keyId ? keyId : undefined,
				keyPassphrase: authMethod === 'key' && keyPassphrase ? keyPassphrase : undefined,
				cols: 80,
				rows: 24,
				shell: shell.trim() || undefined,
				injectColors: getSettings().typeShellSetup,
				sessionLog: sessionLogConfig(),
				showLoginMessage: getSettings().showLoginMessage,
				jumpChain,
				proxy: proxyEnabled ? {
					proxy_type: proxyType,
					host: proxyHost.trim(),
					port: parseInt(proxyPort, 10) || 9050,
					username: proxyUsername.trim() || undefined,
					password: proxyPassword || undefined,
				} : undefined,
			};
			await sshConnect(connectParams);
			if (cancelledId === id) {
				sshDisconnect(id).catch(() => {});
				return;
			}

			const tab = createTab('ssh', `${username.trim()}@${host.trim()}`, id);
			tab.sshConnectParams = connectParams;

			// Reset form
			host = '';
			portStr = '22';
			username = 'root';
			password = '';
			keyPath = '';
			keyId = '';
			keyPassphrase = '';
			shell = '';
			jumpEnabled = false;
			jumpHost = '';
			jumpPortStr = '22';
			jumpUsername = 'root';
			jumpPassword = '';
			jumpKeyPath = '';
			jumpKeyPassphrase = '';
			proxyEnabled = false;
			proxyType = 'socks5';
			proxyHost = '127.0.0.1';
			proxyPort = '9050';
			proxyUsername = '';
			proxyPassword = '';
			error = undefined;
			open = false;
		} catch (err) {
			if (cancelledId !== id) error = String(err);
		} finally {
			if (attemptId === id) connecting = false;
		}
	}

	function handleClose(): void {
		if (connecting && attemptId) {
			cancelledId = attemptId;
			sshCancelConnect(attemptId).catch(() => {});
			connecting = false;
		}
		open = false;
	}
</script>

<Modal {open} onclose={handleClose} title={t('session.quick_connect')}>
	<form class="form" onsubmit={(e) => { e.preventDefault(); handleConnect(); }}>
		<div class="row">
			<div class="field-host">
				<Input label={t('session.host')} bind:value={host} placeholder="192.168.1.1" disabled={connecting} />
			</div>
			<div class="field-port">
				<Input label={t('session.port')} bind:value={portStr} type="number" placeholder="22" disabled={connecting} />
			</div>
		</div>

		<Input label={t('session.username')} bind:value={username} placeholder="root" disabled={connecting} />

		<div class="auth-section">
			<span class="auth-label">{t('session.auth_method')}</span>
			<div class="auth-toggle">
				<button
					type="button"
					class="auth-btn"
					class:active={authMethod === 'password'}
					disabled={connecting}
					onclick={() => (authMethod = 'password')}
				>
					{t('session.auth_password')}
				</button>
				<button
					type="button"
					class="auth-btn"
					class:active={authMethod === 'key'}
					disabled={connecting}
					onclick={() => (authMethod = 'key')}
				>
					{t('session.auth_key')}
				</button>
			</div>
		</div>

		{#if authMethod === 'password'}
			<Input label={t('session.password')} bind:value={password} type="password" disabled={connecting} />
		{:else}
			<KeyPicker bind:path={keyPath} bind:keyId disabled={connecting} />
			{#if !keyId}
				<Input label={t('session.passphrase_optional')} bind:value={keyPassphrase} type="password" disabled={connecting} />
			{/if}
		{/if}

		<div class="shell-field">
			<Input label={t('session.login_shell_optional')} bind:value={shell} placeholder="fish -l" disabled={connecting} />
			<p class="shell-hint">{t('session.login_shell_hint')}</p>
		</div>

		<div class="jump-section">
			<label class="jump-toggle">
				<input type="checkbox" bind:checked={jumpEnabled} disabled={connecting} />
				<span class="jump-toggle-text">{t('session.jump_host_enable')}</span>
			</label>

			{#if jumpEnabled}
				<p class="jump-hint">{t('session.jump_host_hint')}</p>
				<div class="jump-fields">
					<div class="row">
						<div class="field-host">
							<Input label={t('session.jump_host')} bind:value={jumpHost} placeholder="bastion.example.com" disabled={connecting} />
						</div>
						<div class="field-port">
							<Input label={t('session.port')} bind:value={jumpPortStr} type="number" placeholder="22" disabled={connecting} />
						</div>
					</div>
					<Input label={t('session.username')} bind:value={jumpUsername} placeholder="root" disabled={connecting} />

					<div class="auth-section">
						<span class="auth-label">{t('session.auth_method')}</span>
						<div class="auth-toggle">
							<button type="button" class="auth-btn" class:active={jumpAuthMethod === 'password'} disabled={connecting} onclick={() => (jumpAuthMethod = 'password')}>
								{t('session.auth_password')}
							</button>
							<button type="button" class="auth-btn" class:active={jumpAuthMethod === 'key'} disabled={connecting} onclick={() => (jumpAuthMethod = 'key')}>
								{t('session.auth_key')}
							</button>
						</div>
					</div>

					{#if jumpAuthMethod === 'password'}
						<Input label={t('session.password')} bind:value={jumpPassword} type="password" disabled={connecting} />
					{:else}
						<KeyPathInput label={t('session.key_path')} bind:value={jumpKeyPath} placeholder="~/.ssh/id_rsa" disabled={connecting} />
						<Input label={t('session.passphrase_optional')} bind:value={jumpKeyPassphrase} type="password" disabled={connecting} />
					{/if}
				</div>
			{/if}
		</div>

		<div class="proxy-section">
			<label class="proxy-toggle">
				<input type="checkbox" bind:checked={proxyEnabled} disabled={connecting} />
				<span class="proxy-toggle-text">{t('proxy.connect_via')}</span>
			</label>

			{#if proxyEnabled}
				<div class="proxy-fields">
					<div class="proxy-type-row">
						<button type="button" class="proxy-type-btn" class:active={proxyType === 'socks5'} onclick={() => (proxyType = 'socks5')} disabled={connecting}>SOCKS5</button>
						<button type="button" class="proxy-type-btn" class:active={proxyType === 'socks4'} onclick={() => (proxyType = 'socks4')} disabled={connecting}>SOCKS4</button>
						<button type="button" class="proxy-type-btn" class:active={proxyType === 'http'} onclick={() => (proxyType = 'http')} disabled={connecting}>HTTP</button>
					</div>
					<div class="row">
						<div class="field-host">
							<Input label={t('proxy.host')} bind:value={proxyHost} placeholder="127.0.0.1" disabled={connecting} />
						</div>
						<div class="field-port">
							<Input label={t('session.port')} bind:value={proxyPort} type="number" placeholder="9050" disabled={connecting} />
						</div>
					</div>
					<div class="row">
						<div class="field-host">
							<Input label={t('proxy.username_optional')} bind:value={proxyUsername} disabled={connecting} />
						</div>
						<div class="field-host">
							<Input label={t('session.password_optional')} bind:value={proxyPassword} type="password" disabled={connecting} />
						</div>
					</div>
					<p class="proxy-hint">
						{proxyType === 'socks5' ? t('proxy.hint_socks5') : proxyType === 'http' ? t('proxy.hint_http') : t('proxy.hint_socks4')}
					</p>
				</div>
			{/if}
		</div>

		<ConnectSteps id={attemptId} active={connecting} failed={!connecting && !!error} />

		{#if error}
			<div class="error-message">{error}</div>
		{/if}
	</form>

	{#snippet actions()}
		<Button variant="secondary" onclick={handleClose}>
			{t('common.cancel')}
		</Button>
		<Button variant="primary" onclick={handleConnect} disabled={!canConnect}>
			{#if connecting}
				<span class="spinner"></span>
				{t('session.connecting')}
			{:else}
				{t('session.connect')}
			{/if}
		</Button>
	{/snippet}
</Modal>

<style>
	.form {
		display: flex;
		flex-direction: column;
		gap: 12px;
	}

	.row {
		display: flex;
		gap: 10px;
		align-items: flex-start;
	}

	.field-host {
		flex: 1;
		min-width: 0;
	}

	.field-port {
		width: 80px;
		flex-shrink: 0;
	}

	.auth-section {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.auth-label {
		font-size: 0.6875rem;
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.05em;
		color: var(--color-text-secondary);
	}

	.shell-field {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.shell-hint {
		margin: 0;
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
	}

	/* The same segmented control as the session editor's. */
	.auth-toggle {
		display: flex;
		gap: 2px;
		padding: 3px;
		background: var(--color-bg-primary);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-btn);
	}

	.auth-btn {
		flex: 1 1 auto;
		min-width: 0;
		padding: 6px 10px;
		font-family: var(--font-sans);
		font-size: 0.8125rem;
		font-weight: 500;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		border: none;
		border-radius: 6px;
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		transition:
			background-color var(--duration-default) var(--ease-default),
			color var(--duration-default) var(--ease-default);
	}

	.auth-btn:hover:not(:disabled):not(.active) {
		color: var(--color-text-primary);
	}

	.auth-btn.active {
		background-color: var(--color-bg-elevated);
		color: var(--color-accent);
		box-shadow: 0 1px 2px rgba(0, 0, 0, 0.25), inset 0 0 0 1px var(--color-border);
	}

	.auth-btn:disabled {
		opacity: 0.4;
		cursor: not-allowed;
	}

	.error-message {
		padding: 8px 12px;
		font-size: 0.8125rem;
		color: var(--color-danger);
		background-color: color-mix(in srgb, var(--color-danger) 8%, transparent);
		border: 1px solid color-mix(in srgb, var(--color-danger) 20%, transparent);
		border-radius: var(--radius-btn);
	}

	.spinner {
		display: inline-block;
		width: 14px;
		height: 14px;
		border: 2px solid var(--color-border);
		border-top-color: #fff;
		border-radius: 50%;
		animation: spin 0.6s linear infinite;
	}

	@keyframes spin {
		to {
			transform: rotate(360deg);
		}
	}

	.jump-section {
		display: flex;
		flex-direction: column;
		gap: 10px;
		padding-top: 4px;
	}

	.jump-toggle {
		display: flex;
		align-items: center;
		gap: 8px;
		cursor: pointer;
	}

	.jump-toggle input {
		width: 14px;
		height: 14px;
		accent-color: var(--color-accent);
	}

	.jump-toggle-text {
		font-size: 0.8125rem;
		font-weight: 500;
		color: var(--color-text-primary);
	}


	.jump-hint {
		margin: 0;
		font-size: 0.6875rem;
		color: var(--color-text-secondary);
	}

	.jump-fields {
		display: flex;
		flex-direction: column;
		gap: 10px;
		padding: 10px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-btn);
		background-color: var(--color-surface-hover);
	}

	.proxy-section {
		display: flex;
		flex-direction: column;
		gap: 10px;
		padding-top: 4px;
	}

	.proxy-toggle {
		display: flex;
		align-items: center;
		gap: 8px;
		cursor: pointer;
	}

	.proxy-toggle input[type="checkbox"] {
		width: 14px;
		height: 14px;
		accent-color: var(--color-accent);
		cursor: pointer;
	}

	.proxy-toggle-text {
		font-size: 0.8125rem;
		font-weight: 500;
		color: var(--color-text-primary);
	}

	.proxy-fields {
		display: flex;
		flex-direction: column;
		gap: 10px;
		padding: 10px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-btn);
		background-color: var(--color-surface-hover);
	}

	.proxy-type-row {
		display: flex;
		gap: 0;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-btn);
		overflow: hidden;
	}

	.proxy-type-btn {
		flex: 1;
		padding: 5px 8px;
		font-family: var(--font-sans);
		font-size: 0.6875rem;
		font-weight: 500;
		border: none;
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		transition: background-color var(--duration-default) var(--ease-default), color var(--duration-default) var(--ease-default);
	}

	.proxy-type-btn.active {
		background-color: var(--color-accent);
		color: #fff;
	}

	.proxy-type-btn:not(.active):hover {
		background-color: var(--color-surface-hover);
	}

	.proxy-hint {
		margin: 0;
		font-size: 0.625rem;
		color: var(--color-text-secondary);
		opacity: 0.7;
	}
</style>
