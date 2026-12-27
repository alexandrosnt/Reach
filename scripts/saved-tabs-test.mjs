import { strict as assert } from 'node:assert';
import { parseSavedTabs, toSavedTabs } from '../src/lib/sessions/saved-tabs.ts';

const tab = (type, extra = {}) => ({ type, active: false, ...extra });

// Order, duplicates and the tab in front are kept.
assert.deepEqual(
	toSavedTabs([
		tab('ssh', { savedSessionId: 'a' }),
		tab('local'),
		tab('ssh', { savedSessionId: 'a', active: true }),
		tab('rdp', { savedSessionId: 'b' }),
	]),
	[
		{ kind: 'session', sessionId: 'a' },
		{ kind: 'local' },
		{ kind: 'session', sessionId: 'a', active: true },
		{ kind: 'session', sessionId: 'b' },
	]
);

// Quick Connect and container shells have nothing saved to open them from; a WSL session does.
assert.deepEqual(
	toSavedTabs([
		tab('ssh', { active: true }),
		tab('local', { localCommand: { program: 'docker', args: ['exec'] } }),
		tab('local', { localCommand: { program: 'wsl.exe', args: [] }, savedSessionId: 'w' }),
	]),
	[{ kind: 'session', sessionId: 'w' }]
);

// Nothing about the login reaches storage.
const stored = JSON.stringify(
	toSavedTabs([tab('ssh', { savedSessionId: 'a', title: 'root@host', sshConnectParams: { host: 'host', password: 'secret' } })])
);
assert.equal(stored, '[{"kind":"session","sessionId":"a"}]');

// Round trip, and anything unreadable is an empty list.
assert.deepEqual(parseSavedTabs(stored), [{ kind: 'session', sessionId: 'a' }]);
for (const bad of [null, '', '{', '{}', 'null', '[null, 1, {"kind":"session"}, {"kind":"other"}]']) {
	assert.deepEqual(parseSavedTabs(bad), []);
}

console.log('saved-tabs: all tests passed');
