/**
 * Tests reading hosts out of a MobaXterm session export (.mxtsessions)
 * for the MobaXterm importer, in Node.
 *
 * Run: node scripts/mxt-import-test.mjs
 */

import {
	decodeMxtBytes,
	parseMxtExport,
	splitSubRep,
	sessionUser,
	findExisting,
	findChildFolder
} from '../src/lib/sessions/mxt-import.ts';

let failures = 0;
const check = (name, cond, extra = '') => {
	if (cond) console.log(`  PASS  ${name}`);
	else {
		failures++;
		console.log(`  FAIL  ${name}${extra ? '\n        ' + extra : ''}`);
	}
};
const section = (s) => console.log(`\n${s}`);

const MXT_SAMPLE = `[SharedSettings]
AllowedEditors=*

[Bookmarks]
SubRep=
ImgNum=42
web1=#109#0%web1.example.com%2222%deploy%%-1%-1%%bastion.local%22%jumpuser%0%0%0%C:\\Users\\me\\.ssh\\id_ed25519%%-1%0%0%0%%1080%%0%0%1#MobaFont#0# #-1
ppk-box=#109#0%10.0.0.12%22%alice%%-1%-1%%%%%0%0%0%_ProfileDir_\\keys\\alice.ppk%%-1%0%0%0%%1080%%0%0%1#MobaFont#0# #-1
kiosk=#126#5%kiosk.local%5901%%%0#MobaFont#0# #-1
Default Settings=#109#0%%22%%%-1%-1%%%%%0%0%0%%%#MobaFont#0# #-1

[Bookmarks_1]
SubRep=work\\prod\\windows
ImgNum=41
DC01=#91#4%dc01.corp.local%3389%CORP\\Administrator%0%-1%-1%-1%-1%0%0%-1%%%%%0%0%#MobaFont#0# #-1
DC01 dup=#91#4%dc01.corp.local%3389%CORP\\Administrator%0%-1%-1%-1%-1%0%0%-1%%%%%0%0%#MobaFont#0# #-1
legacy-telnet=#98#1%10.0.0.99%23%%#MobaFont#0# #-1
WSL-Ubuntu=#105#14%1%%Interactive shell%#MobaFont#0# #-1
bad-port=#109#0%10.0.0.77%99999%root%%-1%-1%%%%%0%0%0%%%#MobaFont#0# #-1
`;

section('parseMxtExport');
const res = parseMxtExport(MXT_SAMPLE);
check('parses valid .mxtsessions', res.ok === true);
if (res.ok) {
	check('imports 5 supported unique hosts', res.hosts.length === 5, `got ${res.hosts.length}`);
	check('skips 4 entries (no_host, duplicate, unsupported, bad_port)', res.skipped.length === 4, `got ${res.skipped.length}`);

	const ssh = res.hosts.find((h) => h.name === 'web1');
	check('SSH host, port, user parsed', ssh?.kind === 'ssh' && ssh.host === 'web1.example.com' && ssh.port === 2222 && ssh.username === 'deploy');
	check('SSH keyPath parsed & non-ppk', ssh?.keyPath === 'C:\\Users\\me\\.ssh\\id_ed25519' && ssh.isPpkKey === false);
	check('SSH jump host parsed', ssh?.jump.length === 1 && ssh.jump[0].host === 'bastion.local' && ssh.jump[0].username === 'jumpuser');

	const ppk = res.hosts.find((h) => h.name === 'ppk-box');
	check('PPK key flagged', ppk?.isPpkKey === true);

	const rdp = res.hosts.find((h) => h.name === 'DC01');
	check('RDP domain/user split', rdp?.kind === 'rdp' && rdp.domain === 'CORP' && rdp.username === 'Administrator' && rdp.port === 3389);
	check('nested SubRep folders parsed', JSON.stringify(rdp?.folder) === JSON.stringify(['work', 'prod', 'windows']));

	const vnc = res.hosts.find((h) => h.name === 'kiosk');
	check('VNC parsed', vnc?.kind === 'vnc' && vnc.port === 5901);

	const wsl = res.hosts.find((h) => h.name === 'WSL-Ubuntu');
	check('WSL parsed', wsl?.kind === 'wsl' && wsl.wslDistro === 'Ubuntu');

	check('hostless template skipped as no_host', res.skipped.some((s) => s.label === 'Default Settings' && s.reason === 'no_host'));
	check('duplicate skipped', res.skipped.some((s) => s.label === 'DC01 dup' && s.reason === 'duplicate'));
	check('Telnet skipped as unsupported', res.skipped.some((s) => s.label === 'legacy-telnet' && s.reason === 'unsupported' && s.type === 'Telnet'));
	check('out-of-range port skipped as bad_port', res.skipped.some((s) => s.label === 'bad-port' && s.reason === 'bad_port'));
}

section('decodeMxtBytes (UTF-8 vs Windows-1251)');
const utf8Bytes = new TextEncoder().encode('Сервер=#91#4%10.0.0.1%3389%Администратор%0%#MobaFont');
const decUtf8 = decodeMxtBytes(utf8Bytes);
check('detects UTF-8', decUtf8.encoding === 'utf-8' && decUtf8.text.includes('Администратор'));

// "Администратор" in Windows-1251
const cp1251Bytes = new Uint8Array([0xc0, 0xe4, 0xec, 0xe8, 0xed, 0xe8, 0xf1, 0xf2, 0xf0, 0xe0, 0xf2, 0xee, 0xf0]);
const decCp1251 = decodeMxtBytes(cp1251Bytes);
check('falls back to windows-1251 for Cyrillic bytes', decCp1251.encoding === 'windows-1251' && decCp1251.text === 'Администратор');

section('helpers');
check('splitSubRep handles backslashes and slashes', JSON.stringify(splitSubRep('work\\PS/vlan118')) === JSON.stringify(['work', 'PS', 'vlan118']));
check('empty export returns no_hosts', parseMxtExport('[SharedSettings]\nAllowedEditors=*').ok === false);

if (res.ok) {
	const ssh = res.hosts[0];
	const existing = [{ id: '1', name: 'x', host: 'WEB1.EXAMPLE.COM', port: 2222, username: 'deploy', auth_method: { type: 'Password' }, folder_id: null, tags: [] }];
	check('findExisting matches case-insensitively', findExisting(ssh, existing)?.id === '1');
	const vnc = res.hosts.find((h) => h.kind === 'vnc');
	check('sessionUser returns empty for VNC even with fallback', sessionUser(vnc, 'admin') === '');
	const folders = [{ id: 'f1', name: 'work', parent_id: null, vault_id: null }];
	check('findChildFolder reuses existing folder', findChildFolder('work', null, null, folders)?.id === 'f1');
}

console.log(`\n${failures === 0 ? 'ALL PASSED' : `${failures} FAILED`}`);
process.exit(failures === 0 ? 0 : 1);
