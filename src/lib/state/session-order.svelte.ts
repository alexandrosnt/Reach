/**
 * The order the session list was dragged into on this device. Ids only, in
 * local storage: writing it into the sessions would rewrite encrypted records
 * on every drag, and change the list of everyone in a shared vault.
 */

const KEY = 'reach-session-order';

function load(): string[] {
	try {
		const v = JSON.parse(localStorage.getItem(KEY) ?? '[]');
		return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
	} catch {
		return [];
	}
}

let order = $state.raw<string[]>(typeof localStorage === 'undefined' ? [] : load());

export function sessionOrder(): string[] {
	return order;
}

export function setSessionOrder(ids: string[]): void {
	order = ids;
	try {
		localStorage.setItem(KEY, JSON.stringify(ids));
	} catch {
		// Storage full or unavailable: the order lasts until Reach closes.
	}
}
