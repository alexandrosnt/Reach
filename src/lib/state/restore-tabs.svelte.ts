/**
 * Opening the last run's tabs again (Settings > General, off by default).
 *
 * The list is saved whenever a tab opens, closes or moves, not on exit, so
 * it also survives a crash or the computer shutting down.
 */

import { sessionKind, sessionList, sessionUntrustedSecretRefs, type SessionConfig } from '#lib/ipc/sessions.js';
import { openRdpTab, openVncTab, openWslTab, savedInput, sessionsWithRefs, sshParams } from '#lib/sessions/open-tab.js';
import { parseSavedTabs, toSavedTabs } from '#lib/sessions/saved-tabs.js';
import { requestSessionAction } from './palette.svelte.js';
import { getSettings } from './settings.svelte.js';
import { activateTab, createTab, getTabs, type Tab } from './tabs.svelte.js';

const KEY = 'reach-open-tabs';

let started = false;
/** Until the old list has been read and opened, it must not be overwritten. */
let restored = $state(false);

/** Keep the saved list in step with the open tabs. Call from an effect. */
export function saveOpenTabs(): void {
	if (!restored) return;
	try {
		if (getSettings().openLastSession) localStorage.setItem(KEY, JSON.stringify(toSavedTabs(getTabs())));
		else localStorage.removeItem(KEY);
	} catch {
		// Storage full or unavailable: the tabs just are not remembered.
	}
}

/** Open the last run's tabs, once per launch. Call when the vault is open. */
export async function restoreTabs(): Promise<void> {
	if (started) return;
	started = true;
	const saved = getSettings().openLastSession ? parseSavedTabs(localStorage.getItem(KEY)) : [];

	let sessions: SessionConfig[] = [];
	const needsUser = new Set<string>();
	if (saved.some((s) => s.kind === 'session')) {
		try {
			sessions = await sessionList();
		} catch (err) {
			// The old list is left as it is, for the next launch.
			console.error('Could not restore the last tabs:', err);
			return;
		}
		const wanted = new Set(saved.map((s) => (s.kind === 'session' ? s.sessionId : '')));
		await Promise.all(
			sessions
				.filter((s) => wanted.has(s.id))
				.map(async (s) => {
					if (await asksFirst(s, sessions)) needsUser.add(s.id);
				})
		);
	}

	// No await from here on: the tabs appear together, in their old order,
	// and only the one that was in front takes the keyboard.
	let front: Tab | undefined;
	const ask: string[] = [];
	for (const entry of saved) {
		let tab: Tab;
		if (entry.kind === 'local') {
			tab = createTab('local');
		} else {
			const session = sessions.find((s) => s.id === entry.sessionId);
			if (!session) continue; // deleted since
			if (needsUser.has(session.id)) {
				ask.push(session.id);
				continue;
			}
			tab = openSaved(session);
		}
		if (entry.active) front = tab;
	}
	if (front) activateTab(front.id);
	restored = true;

	for (const sessionId of ask) requestSessionAction({ kind: 'connect', sessionId });
}

/** Whether a connect has a question for the user, which the session list asks. */
async function asksFirst(session: SessionConfig, all: SessionConfig[]): Promise<boolean> {
	const kind = sessionKind(session);
	if ((kind === 'ssh' || kind === 'rdp') && !savedInput(session)) return true;
	for (const id of sessionsWithRefs(session, all)) {
		try {
			if (await sessionUntrustedSecretRefs(id)) return true;
		} catch {
			// The connect itself will say what is wrong.
		}
	}
	return false;
}

function openSaved(session: SessionConfig): Tab {
	const kind = sessionKind(session);
	if (kind === 'vnc') return openVncTab(session);
	if (kind === 'wsl') return openWslTab(session);
	const auth = session.auth_method;
	if (kind === 'rdp') return openRdpTab(session, auth.password ?? '', auth.password_ref);

	// No connection yet: the tab's terminal makes it (see Terminal.svelte).
	const tab = createTab('ssh', `${session.username}@${session.host}`, undefined, session.name, session.detected_os);
	tab.savedSessionId = session.id;
	tab.sshConnectParams = sshParams(session, savedInput(session)!, tab.id);
	return tab;
}
