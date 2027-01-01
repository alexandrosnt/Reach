import { test } from 'node:test';
import { strict as assert } from 'node:assert';
import { completeOrder, inOrder, placeBeside } from '../src/lib/sessions/manual-order.ts';

const items = (...ids) => ids.map((id) => ({ id }));
const ids = (list) => list.map((item) => item.id);

test('without a saved order the list stays as it came', () => {
	assert.deepEqual(ids(inOrder(items('c', 'a', 'b'), [])), ['c', 'a', 'b']);
});

test('sessions follow the saved order, new ones come last as they came', () => {
	assert.deepEqual(ids(inOrder(items('new2', 'a', 'new1', 'b'), ['b', 'a'])), ['b', 'a', 'new2', 'new1']);
});

test('the list passed in is not changed', () => {
	const list = items('a', 'b');
	inOrder(list, ['b', 'a']);
	assert.deepEqual(ids(list), ['a', 'b']);
});

test('a session goes before or after the one it is dropped on', () => {
	assert.deepEqual(placeBeside(['a', 'b', 'c'], ['c'], 'a', false), ['c', 'a', 'b']);
	assert.deepEqual(placeBeside(['a', 'b', 'c'], ['a'], 'b', true), ['b', 'a', 'c']);
	assert.deepEqual(placeBeside(['a', 'b', 'c'], ['a'], 'c', true), ['b', 'c', 'a']);
});

test('several keep their own order, whatever order they were selected in', () => {
	assert.deepEqual(placeBeside(['a', 'b', 'c', 'd'], ['d', 'b'], 'a', false), ['b', 'd', 'a', 'c']);
});

test('dropping on one of the moved sessions, or an unknown one, changes nothing', () => {
	assert.deepEqual(placeBeside(['a', 'b'], ['a', 'b'], 'b', false), ['a', 'b']);
	assert.deepEqual(placeBeside(['a', 'b'], ['a'], 'x', false), ['a', 'b']);
});

test('sessions of a closed vault keep their place', () => {
	const order = completeOrder(['a', 'closed', 'b'], ['a', 'b', 'new']);
	assert.deepEqual(order, ['a', 'closed', 'b', 'new']);
	assert.deepEqual(placeBeside(order, ['new'], 'b', false), ['a', 'closed', 'new', 'b']);
});
