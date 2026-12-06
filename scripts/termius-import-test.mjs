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
	findTermiusFolder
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
const record = (dbName, termiusId, decrypted, foreignKeys = {}, foreignKeyArrays = {}) => ({
	dbName,
	termiusId,
	status: 'SYNCHRONIZED',
	foreignKeys,
	foreignKeyArrays,
	decrypted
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
	check('a linked key wins, with its password kept as a fallback', web.auth.type === 'key' && web.auth.keyId === 40 && web.auth.password === 'hunter2');
	check('a password identity stays a password', db.auth.type === 'password' && db.auth.password === 'dbpass');
	check('an identity with neither still imports, prompt at connect', nopass.auth.type === 'none');
	check('the OS name is carried', web.os === 'debian');
	check('only keys with private material are listed', result.data.keys.length === 1 && result.data.keys[0].name === 'Deploy');
	check('the key passphrase is carried', result.data.keys[0].passphrase === 'keypass');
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
