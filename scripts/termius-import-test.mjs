/**
 * Tests joining Termius's decrypted rows into Reach sessions, in Node.
 *
 * Node 24+ strips TypeScript types on import, so the exact module the webview
 * runs is what is under test here.
 *
 * Run: node scripts/termius-import-test.mjs
 */

import {
	parseTermiusSnapshot,
	termiusFolderPath,
	findExistingTermiusHost,
	findTermiusFolder,
	secretsNeeded,
	termiusSshLines
} from '../src/lib/sessions/termius-import.ts';

let failures = 0;
const check = (name, cond, extra = '') => {
	if (cond) console.log(`  PASS  ${name}`);
	else {
		failures++;
		console.log(`  FAIL  ${name}${extra ? '\n        ' + extra : ''}`);
	}
};
const section = (s) => console.log(`\n${s}`);
// As the scan gives them: a secret is only said to be there.
const SECRETS = ['password', 'private_key', 'passphrase'];
const hidden = (row) => Object.fromEntries(Object.entries(row).map(([k, v]) => [k, SECRETS.includes(k) ? true : v]));
const record = (dbName, termiusId, decrypted, foreignKeys = {}, foreignKeyArrays = {}) => ({
	dbName,
	termiusId,
	status: 'SYNCHRONIZED',
	foreignKeys,
	foreignKeyArrays,
	decrypted: hidden(decrypted)
});
const snapshot = (records) => ({ version: 1, source: 'test', records });
const parse = (records) => parseTermiusSnapshot(snapshot(records));

section('input shapes');
{
	check('another version is refused', parseTermiusSnapshot({ version: 2, records: [] }).error === 'unsupported');
	check('a snapshot without records is refused', parseTermiusSnapshot({ version: 1 }).error === 'unsupported');
	const none = parse([record('hosts', 1, { address: '' })]);
	check('a database with no usable host says so', !none.ok && none.error === 'no_hosts');
}

section('hosts, credentials and keys');
{
	const rows = [
		record('hosts', 10, { address: ' 10.0.0.10 ', label: 'Web', os_name: 'debian' }, { ssh_config: 20 }),
		record('ssh_configs', 20, { env_variables: '{}', port: 2222 }, { identity: 30 }),
		record('ssh_identities', 30, { username: 'root', password: 'hunter2', is_visible: false }, { ssh_key: 40 }),
		record('keys', 40, {
			label: 'Deploy',
			private_key: '-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----',
			public_key: 'ssh-ed25519 AAAA deploy',
			passphrase: 'keypass'
		}),
		record('hosts', 11, { address: '10.0.0.11', label: 'DB' }, { ssh_config: 21 }),
		record('ssh_configs', 21, { port: '2200' }, { identity: 31 }),
		record('ssh_identities', 31, { username: 'admin', password: 'dbpass', is_visible: false }),
		record('hosts', 12, { address: '10.0.0.12' }, { ssh_config: 22 }),
		record('ssh_configs', 22, {}, { identity: 32 }),
		record('ssh_identities', 32, { username: 'nopass', is_visible: false })
	];
	const result = parse(rows);
	check('the snapshot parses', result.ok, result.ok ? '' : JSON.stringify(result));
	if (!result.ok) process.exit(1);
	const hosts = result.data.hosts;
	const web = hosts.find((h) => h.name === 'Web');
	const db = hosts.find((h) => h.name === 'DB');
	const nopass = hosts.find((h) => h.name === '10.0.0.12');
	check('hosts are sorted by name', hosts.map((h) => h.name).join() === '10.0.0.12,DB,Web');
	if (!web || !db || !nopass) {
		check('all three hosts are present', false);
		process.exit(1);
	}
	check('the address is trimmed', web.host === '10.0.0.10');
	check('the ssh_config port is used', web.port === 2222);
	check('a port stored as text is read', db.port === 2200);
	check('a host with no label falls back to its address', nopass.name === '10.0.0.12');
	check('the username comes from the identity', web.username === 'root' && db.username === 'admin');
	check('a linked key wins, with its password kept as a fallback', web.auth.type === 'key' && web.auth.keyId === 40 && web.auth.passwordFrom?.termiusId === 30);
	check('a password identity stays a password', db.auth.type === 'password' && db.auth.passwordFrom.termiusId === 31);
	check('an identity with neither still imports, prompt at connect', nopass.auth.type === 'none');
	check('the OS name is carried', web.os === 'debian');
	check('only keys with private material are listed', result.data.keys.length === 1 && result.data.keys[0].name === 'Deploy');
	check('only the secrets of the chosen hosts are asked for',
		JSON.stringify(secretsNeeded([web])) === '[{"dbName":"keys","termiusId":40},{"dbName":"ssh_identities","termiusId":30}]');
	check('a host with nothing saved asks for none', secretsNeeded([nopass]).length === 0);
}

section('folders and tags');
{
	const rows = [
		record('hosts', 1, { address: '10.0.0.1', label: 'One' }, { group: 50, ssh_config: 60 }),
		record('ssh_configs', 60, {}, { identity: 61 }),
		record('ssh_identities', 61, { username: 'root', password: 'x' }),
		record('groups', 50, { label: 'VPS' }, { parent_group: 51 }),
		record('groups', 51, { label: 'Perso' }),
		record('tags', 70, { label: 'prod' }),
		record('tag_hosts', 71, { tag: 70, host: 1 }),
		record('tags', 72, { label: 'prod' }),
		record('tag_hosts', 73, { tag: 72, host: 999 })
	];
	const result = parse(rows);
	check('the snapshot parses', result.ok);
	if (!result.ok) process.exit(1);
	const host = result.data.hosts[0];
	check('the group becomes a folder', host.folderEid === 'g50');
	check('the group hierarchy is kept', termiusFolderPath(host.folderEid, result.data.folders) === 'Perso / VPS');
	check('a parentless group has a root path', termiusFolderPath('g51', result.data.folders) === 'Perso');
	check('tags linked to the host are read once', host.tags.join() === 'prod');
	check('a tag linked to another host is left out', result.data.hosts.every((h) => h.tags.length === 1));
	check('the entries of a cyclic folder do not loop forever', termiusFolderPath('missing', [
		{ eid: 'a', name: 'A', parentEid: 'b' },
		{ eid: 'b', name: 'B', parentEid: 'a' }
	]) === '');
}

section('jump chains');
{
	const rows = [
		record('hosts', 1, { address: '10.0.0.5', label: 'Target' }, { ssh_config: 100 }),
		record('ssh_configs', 100, {}, { identity: 101 }),
		record('ssh_identities', 101, { username: 'target', password: 't' }),
		record('host_chains', 102, {}, { ssh_config: 100 }, { hosts_chain: [2, 3] }),
		record('hosts', 2, { address: '10.0.0.2', label: 'Bastion' }, { ssh_config: 200 }),
		record('ssh_configs', 200, { port: 2022 }, { identity: 201 }),
		record('ssh_identities', 201, { username: 'jump', password: 'j' }, { ssh_key: 300 }),
		record('keys', 300, { label: 'Jump key', private_key: 'KEY' }),
		record('hosts', 3, { address: '10.0.0.3' }, { ssh_config: 300 }),
		record('ssh_configs', 300, {}, { identity: 301 }),
		record('ssh_identities', 301, { username: 'second', password: 's' })
	];
	const result = parse(rows);
	check('the snapshot parses', result.ok);
	if (!result.ok) process.exit(1);
	const target = result.data.hosts.find((h) => h.name === 'Target');
	check('both hops are kept in order', target && target.jumps.map((j) => j.host).join() === '10.0.0.2,10.0.0.3');
	check('a hop keeps its port and username', target && target.jumps[0].port === 2022 && target.jumps[0].username === 'jump');
	check('a hop key is referenced too', target && target.jumps[0].auth.type === 'key' && target.jumps[0].auth.keyId === 300);
	check('a hop password stays a password', target && target.jumps[1].auth.type === 'password');
}

section('jump hosts that cannot be resolved');
{
	const target = (chain) => parse([
		record('hosts', 1, { address: '10.0.0.5', label: 'Target' }, { ssh_config: 100 }),
		record('ssh_configs', 100, {}),
		record('hosts', 2, { address: '10.0.0.2', label: 'Bastion' }),
		record('hosts', 3, { label: 'No address' }),
		chain
	]).data.hosts.find((h) => h.name === 'Target');
	const chain = (hops) => record('host_chains', 102, {}, { ssh_config: 100 }, { hosts_chain: hops });
	check('a full chain is importable', target(chain([2])).missingJump === false);
	check('a hop that is gone is not left out in silence', target(chain([2, 99])).missingJump === true);
	check('nor one with no address', target(chain([3])).missingJump === true);
	check('nor a chain in a shape we do not know', target(record('host_chains', 102, { hosts_chain: ['x'] }, { ssh_config: 100 })).missingJump === true);
	check("a hop's secrets are asked for with the host's", secretsNeeded([{ auth: { type: 'none' }, jumps: [{ auth: { type: 'password', passwordFrom: { dbName: 'ssh_identities', termiusId: 5 } } }] }]).length === 1);
}

section('settings and groups');
{
	const hosts = parse([
		record('hosts', 1, { address: 'a', label: 'A' }, { ssh_config: 10 }),
		record('hosts', 2, { address: 'b', label: 'B' }, { ssh_config: 3 }),
		record('ssh_configs', 3, {}),
		record('ssh_configs', 10, {}),
		record('settings', 5, { port: 1111 }, { ssh_config: 10 }),
		record('settings', 10, { port: 2222, proxycommand: 'for-b' }, { ssh_config: 3 })
	]).data.hosts;
	check("settings whose id is another host's ssh_config do not reach it", hosts[0].port === 1111 && hosts[0].proxyCommand === null);
	check('and still reach their own', hosts[1].port === 2222 && hosts[1].proxyCommand === 'for-b');

	const grouped = parse([
		record('hosts', 1, { address: 'plain', label: '1' }, { group: 7 }),
		record('hosts', 2, { address: 'own', label: '2', port: 23 }, { group: 7, ssh_config: 20 }),
		record('ssh_configs', 20, {}, { identity: 21 }),
		record('ssh_identities', 21, { username: 'me' }),
		record('groups', 7, { label: 'Inner' }, { parent_group: 8 }),
		record('groups', 8, { label: 'Outer' }, { parent_group: 7, ssh_config: 30 }),
		record('ssh_configs', 30, { port: 2200 }, { identity: 31 }),
		record('ssh_identities', 31, { username: 'deploy', password: 'x' })
	]).data.hosts;
	check('a host takes the port and login of the groups it is in', grouped[0].port === 2200 && grouped[0].username === 'deploy' && grouped[0].auth.type === 'password');
	check("its own come first, and a group's password is not used for another user", grouped[1].port === 23 && grouped[1].username === 'me' && grouped[1].auth.type === 'none');
}

section('SSH options');
{
	const [host] = parse([
		record('hosts', 1, { address: 'a' }, { ssh_config: 2 }),
		record('ssh_configs', 2, {
			agent_forwarding: true,
			env_variables: JSON.stringify({ A: '1', B: 'x "y"', C: '50%', D: '${HOME}/x', E: 'a\nb' })
		})
	]).data.hosts;
	check('every variable is on the one SetEnv line, escaped',
		termiusSshLines(host).join('|') === String.raw`ForwardAgent yes|SetEnv A=1 B="x \"y\"" C=50%% E="a b"`, termiusSshLines(host).join('|'));
	check('a value that would send a variable of this computer is left out and named', host.skippedEnv.join() === 'D');
	check('what could not be read is reported', parseTermiusSnapshot({ ...snapshot([record('hosts', 1, { address: 'a' })]), unreadable: 3 }).data.unreadable === 3);
}

section('newer Termius shapes');
{
	const rows = [
		// The host names its ssh_config in plaintext; settings link back to it;
		// the identity comes from the relation table rather than the config row.
		record('hosts', 1, { address: '10.0.0.1', label: 'New', ssh_config: 10 }),
		record('ssh_configs', 10, {}),
		record('settings', 99, {
			port: 2201,
			env_variables: '{"FOO":"bar","BAR":"x y","SP ACE":"nope"}',
			proxycommand: 'ssh -W %h:%p bastion'
		}, { ssh_config: 10 }),
		record('ssh_config_identities', 20, {}, { ssh_config: 10, identity: 30 }),
		record('ssh_identities', 30, { username: 'newuser', password: 'newpass' })
	];
	const result = parse(rows);
	check('the snapshot parses', result.ok);
	if (!result.ok) process.exit(1);
	const host = result.data.hosts[0];
	check('a plaintext ssh_config id is followed', host.host === '10.0.0.1');
	check('settings linked by ssh_config supply the port', host.port === 2201);
	check('the relation table supplies the identity', host.username === 'newuser' && host.auth.type === 'password');
	check('remote environment variables are read, invalid names skipped', host.env.length === 2 && host.env[0].key === 'FOO' && host.env[0].value === 'bar' && host.env[1].value === 'x y');
	check('a ProxyCommand is carried', host.proxyCommand === 'ssh -W %h:%p bastion');
}

section('snippets and port forwarding');
{
	const rows = [
		record('hosts', 1, { address: '10.0.0.1' }, { ssh_config: 2 }),
		record('ssh_configs', 2, {}, { identity: 3 }),
		record('ssh_identities', 3, { username: 'root', password: 'x' }),
		record('snippets', 4, { label: '', script: 'df -h' }),
		record('snippets', 5, { label: 'Restart', script: 'systemctl restart app' }),
		record('snippets', 6, { label: 'empty', script: '' }),
		record('pf_rules', 7, { local_port: 8080 })
	];
	const result = parse(rows);
	check('the snapshot parses', result.ok);
	if (!result.ok) process.exit(1);
	check('snippets with a command are kept', result.data.snippets.length === 2);
	check('an unnamed snippet is named from its command', result.data.snippets[0].name === 'df -h');
	check('a named snippet keeps its label', result.data.snippets[1].name === 'Restart');
	check('port forwarding rules are counted, not silently dropped', result.data.portForwardingRules === 1);
}

section('already saved sessions and folders');
{
	const sessions = [
		{ kind: 'ssh', host: '10.0.0.1', port: 22, username: 'root' },
		{ kind: 'rdp', host: '10.0.0.1', port: 22, username: 'root' }
	];
	const host = { host: '10.0.0.1', port: 22, username: 'root' };
	check('an SSH session for the same machine and user is found', findExistingTermiusHost(host, sessions) === sessions[0]);
	check('another port is a different session', findExistingTermiusHost({ ...host, port: 2222 }, sessions) === undefined);
	const folders = [
		{ id: 'f1', name: 'VPS', parent_id: null, vault_id: null },
		{ id: 'f2', name: 'VPS', parent_id: null, vault_id: 'v2' }
	];
	check('a folder in another vault is not reused', findTermiusFolder('VPS', null, null, folders)?.id === 'f1');
	check('a folder is matched by parent too', findTermiusFolder('VPS', 'other', null, folders) === undefined);
}

console.log(failures === 0 ? '\nAll Termius import tests passed.' : `\n${failures} test(s) failed.`);
process.exit(failures === 0 ? 0 : 1);
