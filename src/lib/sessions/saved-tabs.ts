/**
 * The list of open tabs as it is kept between runs. Session ids only: the
 * host, user and secret stay in the vault, so the list says nothing by
 * itself and a session edited meanwhile opens as it is now.
 */

import type { Tab } from '#lib/state/tabs.svelte.js';

export type SavedTab = ({ kind: 'local' } | { kind: 'session'; sessionId: string }) & {
	/** The tab that was in front. */
	active?: boolean;
};

/**
 * The tabs that can be opened again. Left out are those with nothing saved
 * to open them from: a Quick Connect login, whose password is not kept, and
 * a shell inside a container, which may be gone by then.
 */
export function toSavedTabs(tabs: Pick<Tab, 'type' | 'active' | 'savedSessionId' | 'localCommand'>[]): SavedTab[] {
	const saved: SavedTab[] = [];
	for (const tab of tabs) {
		const active = tab.active ? { active: true } : {};
		if (tab.savedSessionId) saved.push({ kind: 'session', sessionId: tab.savedSessionId, ...active });
		else if (tab.type === 'local' && !tab.localCommand) saved.push({ kind: 'local', ...active });
	}
	return saved;
}

export function parseSavedTabs(raw: string | null): SavedTab[] {
	let list: unknown;
	try {
		list = JSON.parse(raw ?? '[]');
	} catch {
		return [];
	}
	if (!Array.isArray(list)) return [];
	return list.filter(
		(x): x is SavedTab => x?.kind === 'local' || (x?.kind === 'session' && typeof x.sessionId === 'string')
	);
}
