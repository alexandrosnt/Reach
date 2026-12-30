/**
 * What a saved session needs to open as a tab, shared by the session list
 * and by restoring the last run's tabs. Nothing here asks the user anything:
 * the prompts are the session list's.
 */

import type { SshConnectParams } from '#lib/ipc/ssh.js';
import { sessionKind, type SessionConfig } from '#lib/ipc/sessions.js';
import type { SecretRef } from '#lib/ipc/pwmanager.js';
import { getSettings, sessionLogConfig } from '#lib/state/settings.svelte.js';
import { createTab, type Tab } from '#lib/state/tabs.svelte.js';

/** What the prompt held when Connect was pressed. */
export interface ConnectInput {
	password: string;
	passphrase: string;
	/** The saved key or agent was refused: log in with `fallbackPassword`. */
	fallback: boolean;
	fallbackPassword: string;
	remember: boolean;
}

/** What an SSH session connects with as saved, or null if the user has to type a secret first. */
export function savedInput(session: SessionConfig): ConnectInput | null {
	const auth = session.auth_method;
	// A key session has everything it needs the moment it names a key:
	// most keys have no passphrase at all, and an imported one carries its
	// own. Asking first made every passphrase-less key look broken: the
	// user typed a password into a passphrase box, and the key then failed
	// to load (issue #46). If the key really is locked, the backend says
	// so and the prompt appears then, which is the only time it helps.
	const ready =
		auth.type === 'Agent' ||
		(auth.type === 'Password' && (!!auth.password || !!auth.password_ref)) ||
		(auth.type === 'Key' && (!!auth.passphrase || !!auth.passphrase_ref || !!auth.key_id || !!auth.path?.trim()));
	if (!ready) return null;
	return {
		// With an entry from a password manager the stored plaintext is
		// not sent: the entry wins (an empty field means "use the entry").
		password: auth.type === 'Password' && !auth.password_ref ? (auth.password ?? '') : '',
		passphrase: auth.type === 'Key' && !auth.passphrase_ref ? (auth.passphrase ?? '') : '',
		fallback: false,
		fallbackPassword: '',
		remember: true,
	};
}

export function sshParams(session: SessionConfig, input: ConnectInput, id: string): SshConnectParams {
	const auth = session.auth_method;
	// In password-fallback mode, password auth is used regardless of the saved method.
	const authType = input.fallback ? 'Password' : auth.type;
	const password = authType === 'Password' ? (input.fallback ? input.fallbackPassword : input.password) : undefined;
	const isKey = authType === 'Key' && auth.type === 'Key';

	return {
		id,
		host: session.host,
		port: session.port,
		username: session.username,
		authMethod: authType.toLowerCase(),
		password,
		// The session's password manager entries, unless something was typed
		// in the prompt for this attempt: then that is what the user means.
		passwordRef: authType === 'Password' && !input.fallback && !password && auth.type === 'Password' ? (auth.password_ref ?? undefined) : undefined,
		keyPath: isKey && auth.path ? auth.path.trim() : undefined,
		keyId: isKey && auth.key_id ? auth.key_id : undefined,
		keyPassphrase: isKey && input.passphrase ? input.passphrase : undefined,
		keyPassphraseRef: isKey && !input.passphrase ? (auth.passphrase_ref ?? undefined) : undefined,
		cols: 80,
		rows: 24,
		shell: session.shell ?? undefined,
		injectColors: getSettings().typeShellSetup,
		sessionLog: sessionLogConfig(),
		showLoginMessage: getSettings().showLoginMessage,
		tryAgentKeys: authType === 'Key' && session.try_agent_keys === true,
		sshOptions: session.ssh_options ?? null,
		// Password manager entries are taken from the stored session.
		sessionId: session.id,
		jumpChain: session.jump_chain?.length
			? session.jump_chain.map((j) => ({
				host: j.host,
				port: j.port,
				username: j.username,
				authMethod: j.auth_method.type.toLowerCase(),
				// A password manager entry wins; the plaintext goes only without one.
				password: j.auth_method.type === 'Password' && !j.auth_method.password_ref ? j.auth_method.password : undefined,
				passwordRef: j.auth_method.type === 'Password' ? (j.auth_method.password_ref ?? undefined) : undefined,
				keyPath: j.auth_method.type === 'Key' ? j.auth_method.path : undefined,
				keyId: j.auth_method.type === 'Key' ? j.auth_method.key_id : undefined,
				keyPassphrase: j.auth_method.type === 'Key' && !j.auth_method.passphrase_ref ? j.auth_method.passphrase : undefined,
				keyPassphraseRef: j.auth_method.type === 'Key' ? (j.auth_method.passphrase_ref ?? undefined) : undefined,
			}))
			: undefined,
		proxy: session.proxy
			? {
				proxy_type: session.proxy.proxy_type,
				host: session.proxy.host,
				port: session.proxy.port,
				username: session.proxy.username ?? undefined,
				password: session.proxy.password_ref ? undefined : (session.proxy.password ?? undefined),
				password_ref: session.proxy.password_ref ?? undefined,
			}
			: undefined,
	};
}

/** Open a desktop tab for an RDP session. The panel connects once it knows its size. */
export function openRdpTab(session: SessionConfig, password: string, passwordRef?: SecretRef | null): Tab {
	const tab = createTab('rdp', `${session.username}@${session.host}`, undefined, session.name, session.detected_os ?? 'windows');
	tab.savedSessionId = session.id;
	tab.rdpConnectParams = {
		id: tab.id,
		host: session.host,
		port: session.port,
		username: session.username,
		// The backend fetches the password from the manager; none goes beside it.
		password: passwordRef ? '' : password,
		passwordRef: passwordRef ?? null,
		sessionId: session.id,
		domain: session.domain ?? undefined,
		sharePath: session.share_path ?? undefined,
		shareClipboard: session.share_clipboard ?? undefined,
		width: 0,
		height: 0,
	};
	return tab;
}

/**
 * Open a desktop tab for a VNC session. A VNC server may ask for no
 * password at all, so a session without one connects as it is; one that
 * does ask says so on the panel.
 */
export function openVncTab(session: SessionConfig): Tab {
	const auth = session.auth_method;
	const tab = createTab('vnc', session.host, undefined, session.name, session.detected_os ?? null);
	tab.savedSessionId = session.id;
	tab.vncConnectParams = {
		id: tab.id,
		host: session.host,
		port: session.port,
		password: auth.type === 'Password' && !auth.password_ref ? (auth.password ?? '') : '',
		passwordRef: auth.type === 'Password' ? (auth.password_ref ?? null) : null,
		sessionId: session.id,
		viaSessionId: session.via_session_id ?? null,
	};
	return tab;
}

/** Open a terminal tab running a local WSL distribution. */
export function openWslTab(session: SessionConfig): Tab {
	const distro = session.wsl_distro?.trim();
	const args = distro ? ['-d', distro] : [];
	if (session.username?.trim()) {
		args.push('-u', session.username.trim());
	}
	const tab = createTab(
		'local',
		distro ? `${distro} · WSL` : 'WSL',
		`wsl-${crypto.randomUUID()}`,
		session.name,
		undefined,
		{ program: 'wsl.exe', args },
		distro ?? ''
	);
	tab.savedSessionId = session.id;
	return tab;
}

function hasRefs(s: SessionConfig): boolean {
	const ref = (a: SessionConfig['auth_method']) => !!(a.type === 'Password' ? a.password_ref : a.type === 'Key' ? a.passphrase_ref : null);
	return ref(s.auth_method) || (s.jump_chain ?? []).some((j) => ref(j.auth_method)) || !!s.proxy?.password_ref;
}

/**
 * The sessions whose password manager entries a connect to `session` would
 * use: its own, and those of the SSH session a VNC one goes through.
 */
export function sessionsWithRefs(session: SessionConfig, all: SessionConfig[]): string[] {
	const ids: string[] = [];
	if (hasRefs(session)) ids.push(session.id);
	const via = sessionKind(session) === 'vnc' ? session.via_session_id : null;
	if (via) {
		const viaSession = all.find((s) => s.id === via);
		if (!viaSession || hasRefs(viaSession)) ids.push(via);
	}
	return ids;
}
