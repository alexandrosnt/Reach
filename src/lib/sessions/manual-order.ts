/**
 * The order sessions were dragged into, as a list of ids.
 *
 * Ids in the list whose session is not there now (deleted, or in a vault that
 * is closed) are passed over, so they keep their place for when it is back.
 */

/** The items in the saved order; ones it does not know follow as they came. */
export function inOrder<T extends { id: string }>(items: T[], order: string[]): T[] {
	const rank = new Map(order.map((id, i) => [id, i]));
	const at = (item: T) => rank.get(item.id) ?? order.length;
	return [...items].sort((a, b) => at(a) - at(b));
}

/** The saved order with every id it does not know yet added at the end. */
export function completeOrder(order: string[], ids: string[]): string[] {
	const known = new Set(order);
	return [...order, ...ids.filter((id) => !known.has(id))];
}

/** `moved` taken out and put before or after `target`, in the order they had. */
export function placeBeside(order: string[], moved: string[], target: string, after: boolean): string[] {
	const moving = new Set(moved);
	const rest = order.filter((id) => !moving.has(id));
	const at = rest.indexOf(target);
	if (at < 0) return order;
	rest.splice(after ? at + 1 : at, 0, ...order.filter((id) => moving.has(id)));
	return rest;
}
