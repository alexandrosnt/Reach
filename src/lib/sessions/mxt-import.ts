/**
 * Reading hosts out of a MobaXterm session export (.mxtsessions).
 *
 * MobaXterm writes an INI-like file with `[Bookmarks]` / `[Bookmarks_N]`
 * sections, `SubRep=` nested folder paths (backslash-separated), and entries
 * of the form `Name=#<icon>#<type>%<field0>%<field1>%...#<terminal_tail>`.
 *
 * SSH (0), RDP (4), VNC (5) and WSL (14) entries become hosts. RDP usernames
 * containing `DOMAIN\user` are split into `domain` and `username`. SSH jump
 * hosts (gateway fields 7..9) become `jump_chain`. Everything else (Telnet,
 * FTP, SFTP, Serial, hostless templates) is listed as skipped with the reason.
 *
 * MobaXterm often saves `.mxtsessions` in the local Windows code page (e.g.
 * Windows-1251 on Cyrillic systems) rather than UTF-8, so `decodeMxtBytes`
 * validates strict UTF-8 first and falls back to `windows-1251`.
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
	/** SSH only: private key file path as stored by MobaXterm. */
	keyPath: string | null;
	/** True when `keyPath` ends with `.ppk` (PuTTY format, needs OpenSSH conversion for Reach). */
	isPpkKey: boolean;
	/** WSL only: distribution name (e.g. "Ubuntu"). */
	wslDistro: string | null;
	/** Nested folder path from `SubRep`, outermost first; empty at root. */
	folder: string[];
	/** SSH only: jump host configured in MobaXterm SSH gateway settings. */
	jump: MxtJumpHost[];
}

export type MxtSkipReason = 'no_host' | 'bad_port' | 'unsupported' | 'duplicate';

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
	'13': 'AWS S3',
	'15': 'WSL'
};

/**
 * Decode raw `.mxtsessions` bytes: strict UTF-8 first, falling back to
 * `windows-1251` for non-UTF-8 Cyrillic exports produced on Windows.
 */
export function decodeMxtBytes(bytes: Uint8Array): { text: string; encoding: 'utf-8' | 'windows-1251' } {
	try {
		return { text: new TextDecoder('utf-8', { fatal: true }).decode(bytes), encoding: 'utf-8' };
	} catch {
		return { text: new TextDecoder('windows-1251').decode(bytes), encoding: 'windows-1251' };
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

		const eq = line.indexOf('=');
		if (eq === -1) continue;
		const key = line.slice(0, eq).trim();
		const val = line.slice(eq + 1).trimStart();

		if (key === 'SubRep') {
			folder = splitSubRep(val);
			continue;
		}
		if (key === 'ImgNum') continue;

		const match = val.match(/^#(\d+)#(\d+)%(.*)$/);
		if (!match) continue;

		const idx = seq++;
		const typeCode = match[2];
		const mainPart = match[3].split('#')[0];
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
			const username = (f[2] ?? '').trim();
			const jumpHost = (f[7] ?? '').trim();
			const jumpPort = parsePort(f[8] ?? '', 22) ?? 22;
			const jumpUser = (f[9] ?? '').trim();
			const keyRaw = (f[13] ?? '').trim();
			const keyPath = keyRaw || null;
			const isPpkKey = keyPath !== null && /\.ppk$/i.test(keyPath);

			const twice = hosts.some(
				(h) => h.kind === 'ssh' && h.host.toLowerCase() === host.toLowerCase() && h.port === port && h.username === username
			);
			if (twice) {
				skipped.push({ label, reason: 'duplicate' });
				continue;
			}

			const jump: MxtJumpHost[] = jumpHost ? [{ host: jumpHost, port: jumpPort, username: jumpUser }] : [];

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
			const rawUser = (f[2] ?? '').trim();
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
