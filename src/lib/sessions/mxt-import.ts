/**
 * Reading hosts out of a MobaXterm session export (.mxtsessions).
 *
 * MobaXterm writes an INI-like file with `[Bookmarks]` / `[Bookmarks_N]`
 * sections, `SubRep=` nested folder paths (backslash-separated), and entries
 * of the form `Name=#<icon>#<type>%<field0>%<field1>%...#<terminal_tail>`.
 *
 * SSH (0), RDP (4), VNC (5) and WSL (14) entries become hosts. RDP usernames
 * containing `DOMAIN\user` are split into `domain` and `username`. SSH jump
 * hosts (gateway fields 7..9 and 14) become `jump_chain`. Everything else
 * (Telnet, FTP, SFTP, Serial, hostless templates) is listed as skipped with
 * the reason. So is an RDP or VNC entry behind an SSH gateway: saved without
 * it, the session would go straight to whatever has that address here.
 *
 * MobaXterm saves `.mxtsessions` in the Windows code page of the computer, not
 * in UTF-8, and does not say which one. The format has no public description
 * by its maker; the field order is the one worked out in
 * https://gist.github.com/Ruzgfpegk/ab597838e4abbe8de30d7224afd062ea
 *
 * Passwords are never stored in `.mxtsessions` exports and are never read.
 * Kept apart from the dialog so it can be tested directly in Node.
 */

import type { Folder, SessionConfig, SessionKind } from '#lib/ipc/sessions.js';

export type MxtKind = SessionKind;

export interface MxtJumpHost {
	host: string;
	port: number;
	username: string;
	keyPath: string | null;
}

export interface MxtImportHost {
	/** Position in the export, unique within one file. */
	id: string;
	kind: MxtKind;
	name: string;
	host: string;
	port: number;
	username: string;
	/** Windows logon domain, RDP only. */
	domain: string | null;
	/** SSH only: private key file path. */
	keyPath: string | null;
	/** Whether the host or one of its gateways uses a PuTTY key (.ppk), which has to be converted first. */
	isPpkKey: boolean;
	/** WSL only: distribution name (e.g. "Ubuntu"). */
	wslDistro: string | null;
	/** Nested folder path from `SubRep`, outermost first; empty at root. */
	folder: string[];
	/** SSH only: jump host configured in MobaXterm SSH gateway settings. */
	jump: MxtJumpHost[];
}

export type MxtSkipReason = 'no_host' | 'bad_port' | 'unsupported' | 'duplicate' | 'gateway';

export interface MxtSkipped {
	label: string;
	reason: MxtSkipReason;
	type?: string;
}

export type MxtParseResult =
	| { ok: true; hosts: MxtImportHost[]; skipped: MxtSkipped[] }
	| { ok: false; error: 'no_hosts' };

const DEFAULT_PORT: Record<MxtKind, number> = { ssh: 22, rdp: 3389, vnc: 5900, wsl: 0 };

const UNSUPPORTED_TYPE_NAMES: Record<string, string> = {
	'1': 'Telnet',
	'2': 'Rlogin',
	'3': 'XDMCP',
	'6': 'FTP',
	'7': 'SFTP',
	'8': 'Serial',
	'9': 'File',
	'10': 'Shell',
	'11': 'Browser',
	'12': 'Mosh',
	'13': 'AWS S3'
};

/** The Windows code page of each language that does not use the Western one. */
const CODE_PAGES: Record<string, string> = {
	be: 'windows-1251',
	bg: 'windows-1251',
	cs: 'windows-1250',
	el: 'windows-1253',
	he: 'windows-1255',
	hu: 'windows-1250',
	ja: 'shift_jis',
	ko: 'euc-kr',
	pl: 'windows-1250',
	ru: 'windows-1251',
	sk: 'windows-1250',
	tr: 'windows-1254',
	uk: 'windows-1251',
	zh: 'gbk'
};

/**
 * Decode raw `.mxtsessions` bytes: strict UTF-8 first, else the code page of
 * the first of the user's languages that has one of its own. A language with
 * the Western code page does not settle it, since English is often set on a
 * computer that uses another.
 */
export function decodeMxtBytes(bytes: Uint8Array, languages: readonly string[]): { text: string; encoding: string } {
	try {
		return { text: new TextDecoder('utf-8', { fatal: true }).decode(bytes), encoding: 'utf-8' };
	} catch {
		const pages = languages.map((l) => CODE_PAGES[l.toLowerCase().split('-')[0]]);
		const encoding = pages.find(Boolean) ?? 'windows-1252';
		return { text: new TextDecoder(encoding).decode(bytes), encoding };
	}
}

/** Split a MobaXterm `SubRep` path (`a\b\c`) into folder segments. */
export function splitSubRep(subRep: string): string[] {
	return subRep
		.split(/[\\/]+/)
		.map((s) => s.trim())
		.filter(Boolean);
}

function parsePort(raw: string, fallback: number): number | null {
	const s = raw.trim();
	if (!s || s === '0') return fallback;
	if (!/^\d+$/.test(s)) return null;
	const n = Number(s);
	return n >= 1 && n <= 65535 ? n : null;
}

/** A username field; `<default>` is MobaXterm's own setting, not a name. */
function userField(raw: string | undefined): string {
	const user = (raw ?? '').trim();
	return user === '<default>' ? '' : user;
}

/** A key path with the placeholders MobaXterm puts in it written out. */
function keyField(raw: string | undefined): string | null {
	const path = (raw ?? '').trim().replace(/^_ProfileDir_/, '~').replace(/^_CurrentDrive_(?=:)/, 'C');
	return path || null;
}

export function isPpk(path: string | null): boolean {
	return path !== null && /\.ppk$/i.test(path);
}

/** The gateways of an SSH entry, outermost first; null when a port is not one. */
function parseJumps(hosts = '', ports = '', users = '', keys = ''): MxtJumpHost[] | null {
	const [portList, userList, keyList] = [ports, users, keys].map((list) => list.split('__PIPE__'));
	const jumps: MxtJumpHost[] = [];
	for (const [i, raw] of hosts.split('__PIPE__').entries()) {
		const host = raw.trim();
		if (!host) continue;
		const port = parsePort(portList[i] ?? '', DEFAULT_PORT.ssh);
		if (port === null) return null;
		jumps.push({ host, port, username: userField(userList[i]), keyPath: keyField(keyList[i]) });
	}
	return jumps;
}

/** Older versions wrote a plain number, an on/off setting, in the same place. */
function hasGateway(raw = ''): boolean {
	return !/^-?\d*$/.test(raw.trim());
}

/** The same private address behind two gateways is two machines. */
function sameJumps(a: MxtJumpHost[], b: MxtJumpHost[]): boolean {
	const route = (jumps: MxtJumpHost[]) => jumps.map((j) => `${j.host.toLowerCase()}:${j.port}`).join(' ');
	return route(a) === route(b);
}

/**
 * Parse the text of a MobaXterm `.mxtsessions` file into Reach import hosts.
 */
export function parseMxtExport(raw: string): MxtParseResult {
	const lines = raw.split(/\r?\n/);
	let section = '';
	let folder: string[] = [];
	const hosts: MxtImportHost[] = [];
	const skipped: MxtSkipped[] = [];
	let seq = 0;

	for (const rawLine of lines) {
		const line = rawLine.trim();
		if (!line) continue;
		if (line.startsWith('[') && line.endsWith(']')) {
			section = line.slice(1, -1).trim();
			folder = [];
			continue;
		}
		if (section.toLowerCase() === 'sharedsettings') continue;

		// A session's name may hold a "=" itself, so its value is looked for first.
		const entry = line.match(/^(.*?)=[^=#]*#(\d+)#(\d+)%(.*)$/);
		const eq = line.indexOf('=');
		if (eq === -1) continue;
		const key = (entry ? entry[1] : line.slice(0, eq)).trim();

		if (key === 'SubRep') {
			folder = splitSubRep(line.slice(eq + 1));
			continue;
		}
		if (!entry) continue;

		const idx = seq++;
		const typeCode = entry[3];
		const mainPart = entry[4].split('#')[0];
		const f = mainPart.split('%');
		const label = key || `#${idx + 1}`;

		if (typeCode === '0') {
			// SSH
			const host = (f[0] ?? '').trim();
			if (!host) {
				skipped.push({ label, reason: 'no_host' });
				continue;
			}
			const port = parsePort(f[1] ?? '', DEFAULT_PORT.ssh);
			if (port === null) {
				skipped.push({ label, reason: 'bad_port' });
				continue;
			}
			const username = userField(f[2]);
			const jump = parseJumps(f[7], f[8], f[9], f[14]);
			if (jump === null) {
				skipped.push({ label, reason: 'bad_port' });
				continue;
			}
			const keyPath = keyField(f[13]);
			const isPpkKey = isPpk(keyPath) || jump.some((j) => isPpk(j.keyPath));

			const twice = hosts.some(
				(h) =>
					h.kind === 'ssh' &&
					h.host.toLowerCase() === host.toLowerCase() &&
					h.port === port &&
					h.username === username &&
					sameJumps(h.jump, jump)
			);
			if (twice) {
				skipped.push({ label, reason: 'duplicate' });
				continue;
			}

			hosts.push({
				id: String(idx),
				kind: 'ssh',
				name: label,
				host,
				port,
				username,
				domain: null,
				keyPath,
				isPpkKey,
				wslDistro: null,
				folder: [...folder],
				jump
			});
		} else if (typeCode === '4') {
			// RDP
			const host = (f[0] ?? '').trim();
			if (!host) {
				skipped.push({ label, reason: 'no_host' });
				continue;
			}
			const port = parsePort(f[1] ?? '', DEFAULT_PORT.rdp);
			if (port === null) {
				skipped.push({ label, reason: 'bad_port' });
				continue;
			}
			if (hasGateway(f[12])) {
				skipped.push({ label, reason: 'gateway' });
				continue;
			}
			const rawUser = userField(f[2]);
			let domain: string | null = null;
			let username = rawUser;
			if (rawUser.includes('\\')) {
				const sep = rawUser.indexOf('\\');
				domain = rawUser.slice(0, sep).trim() || null;
				username = rawUser.slice(sep + 1).trim();
			}

			const twice = hosts.some(
				(h) => h.kind === 'rdp' && h.host.toLowerCase() === host.toLowerCase() && h.port === port && h.username === username
			);
			if (twice) {
				skipped.push({ label, reason: 'duplicate' });
				continue;
			}

			hosts.push({
				id: String(idx),
				kind: 'rdp',
				name: label,
				host,
				port,
				username,
				domain,
				keyPath: null,
				isPpkKey: false,
				wslDistro: null,
				folder: [...folder],
				jump: []
			});
		} else if (typeCode === '5') {
			// VNC
			const host = (f[0] ?? '').trim();
			if (!host) {
				skipped.push({ label, reason: 'no_host' });
				continue;
			}
			const port = parsePort(f[1] ?? '', DEFAULT_PORT.vnc);
			if (port === null) {
				skipped.push({ label, reason: 'bad_port' });
				continue;
			}
			if (hasGateway(f[4])) {
				skipped.push({ label, reason: 'gateway' });
				continue;
			}
			const twice = hosts.some((h) => h.kind === 'vnc' && h.host.toLowerCase() === host.toLowerCase() && h.port === port);
			if (twice) {
				skipped.push({ label, reason: 'duplicate' });
				continue;
			}
			hosts.push({
				id: String(idx),
				kind: 'vnc',
				name: label,
				host,
				port,
				username: '',
				domain: null,
				keyPath: null,
				isPpkKey: false,
				wslDistro: null,
				folder: [...folder],
				jump: []
			});
		} else if (typeCode === '14') {
			// WSL
			const distro = label.replace(/^WSL-/i, '').trim() || 'Ubuntu';
			const twice = hosts.some((h) => h.kind === 'wsl' && (h.wslDistro ?? '').toLowerCase() === distro.toLowerCase());
			if (twice) {
				skipped.push({ label, reason: 'duplicate' });
				continue;
			}
			hosts.push({
				id: String(idx),
				kind: 'wsl',
				name: label,
				host: 'localhost',
				port: 0,
				username: '',
				domain: null,
				keyPath: null,
				isPpkKey: false,
				wslDistro: distro,
				folder: [...folder],
				jump: []
			});
		} else {
			skipped.push({
				label,
				reason: 'unsupported',
				type: UNSUPPORTED_TYPE_NAMES[typeCode] ?? `type ${typeCode}`
			});
		}
	}

	if (hosts.length === 0 && skipped.length === 0) return { ok: false, error: 'no_hosts' };
	return { ok: true, hosts, skipped };
}

/**
 * The username a session is saved with: the export's, else the fallback typed
 * in the dialog (VNC and WSL do not require a username).
 */
export function sessionUser(host: MxtImportHost, fallback: string): string {
	return host.username || (host.kind === 'vnc' || host.kind === 'wsl' ? '' : fallback.trim());
}

/** Match an imported host against already-saved Reach sessions. */
export function findExisting(host: MxtImportHost, sessions: SessionConfig[]): SessionConfig | undefined {
	if (host.kind === 'wsl') {
		const distro = (host.wslDistro ?? '').toLowerCase();
		return sessions.find((s) => (s.kind ?? 'ssh') === 'wsl' && (s.wsl_distro ?? '').toLowerCase() === distro);
	}
	const address = host.host.toLowerCase();
	return sessions.find(
		(s) =>
			(s.kind ?? 'ssh') === host.kind &&
			s.host.toLowerCase() === address &&
			s.port === host.port &&
			s.username === host.username
	);
}

/** Reuse an existing child folder in the target vault when re-importing. */
export function findChildFolder(name: string, parentId: string | null, vaultId: string | null, folders: Folder[]): Folder | undefined {
	return folders.find((f) => (f.parent_id ?? null) === parentId && (f.vault_id ?? null) === vaultId && f.name === name);
}
