/**
 * Reading a snapshot of Termius's database for the bulk importer.
 *
 * The Rust command (`termius_scan`) decrypts Termius's IndexedDB and returns
 * flat rows. This module joins them into the things Reach saves: hosts, their
 * credentials, folders and jump chains. Kept apart from the dialog so the
 * mapping can be tested in Node with synthetic data.
 *
 * Termius has no export of its own, so there is nothing to paste: the snapshot
 * always comes from the scan. Secrets stay in memory for the duration of the
 * import and are handed to the same vault commands the session editor uses.
 */

import type { Folder, SessionConfig } from '#lib/ipc/sessions.js';

/** One decrypted IndexedDB row, as `termius_scan` returns it. */
export interface TermiusRecord {
	dbName: string;
	termiusId: number;
	updatedAt?: string;
	status?: string;
	foreignKeys?: Record<string, number>;
	foreignKeyArrays?: Record<string, number[]>;
	decrypted: Record<string, unknown>;
}

export interface TermiusSnapshot {
	version: number;
	source: string;
	records: TermiusRecord[];
}

export interface TermiusKey {
	/** Termius's id, used to link hosts and jump hosts to this key. */
	id: number;
	name: string;
	privateKey: string;
	publicKey: string | null;
	passphrase: string | null;
}

export interface TermiusFolder {
	/** Unique within one snapshot. */
	eid: string;
	name: string;
	parentEid: string | null;
}

export type TermiusAuth =
	| { type: 'key'; keyId: number; password: string | null }
	| { type: 'password'; password: string | null }
	| { type: 'none' };

export interface TermiusJump {
	host: string;
	port: number;
	username: string;
	auth: TermiusAuth;
}

export interface TermiusHost {
	/** Termius's id as a string, unique within one snapshot. */
	id: string;
	name: string;
	host: string;
	port: number;
	username: string;
	folderEid: string | null;
	tags: string[];
	auth: TermiusAuth;
	jumps: TermiusJump[];
	/** `os_name` from Termius, e.g. "debian". */
	os: string | null;
	/** ForwardAgent yes and the host's own ssh_config lines belong to the session. */
	forwardAgent: boolean;
	/** Environment variables Termius would set on the server (SetEnv). */
	env: { key: string; value: string }[];
	/** A ProxyCommand Termius saved for this host, run locally by ssh. */
	proxyCommand: string | null;
}

export interface TermiusSnippet {
	id: number;
	name: string;
	command: string;
}

export interface TermiusImport {
	source: string;
	folders: TermiusFolder[];
	hosts: TermiusHost[];
	keys: TermiusKey[];
	snippets: TermiusSnippet[];
	/** Count only: Reach has no saved port-forwarding profiles to put them in. */
	portForwardingRules: number;
}

export type TermiusParseResult =
	| { ok: true; data: TermiusImport }
	| { ok: false; error: 'unsupported'; detail: string }
	| { ok: false; error: 'no_hosts'; detail: string };

type Indexed = {
	hosts: Map<number, TermiusRecord>;
	sshConfigs: Map<number, TermiusRecord>;
	settings: Map<number, TermiusRecord>;
	groups: Map<number, TermiusRecord>;
	identities: Map<number, TermiusRecord>;
	keys: Map<number, TermiusRecord>;
	sshConfigIdentities: TermiusRecord[];
	hostChains: TermiusRecord[];
	pfRules: TermiusRecord[];
	snippets: TermiusRecord[];
	tags: Map<number, TermiusRecord>;
	tagHosts: TermiusRecord[];
};

function text(value: unknown): string {
	if (typeof value === 'string') return value.trim();
	if (typeof value === 'number' && Number.isFinite(value)) return String(value);
	return '';
}

function number(value: unknown): number | undefined {
	if (typeof value === 'number' && Number.isFinite(value)) return value;
	if (typeof value === 'string' && value.trim() !== '') {
		const parsed = Number(value);
		return Number.isFinite(parsed) ? parsed : undefined;
	}
	return undefined;
}

function boolean(value: unknown): boolean | undefined {
	return typeof value === 'boolean' ? value : undefined;
}

/** Termius stores remote environment variables as a JSON object in a string. */
function environment(value: unknown): { key: string; value: string }[] {
	let parsed: unknown;
	if (value && typeof value === 'object' && !Array.isArray(value)) {
		parsed = value;
	} else {
		const raw = text(value);
		if (!raw || raw === '{}') return [];
		try {
			parsed = JSON.parse(raw);
		} catch {
			return [];
		}
	}
	if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return [];
	return Object.entries(parsed)
		.map(([key, item]) => ({ key, value: String(item) }))
		.filter((entry) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(entry.key));
}

function indexRecords(records: TermiusRecord[]): Indexed {
	const indexed: Indexed = {
		hosts: new Map(),
		sshConfigs: new Map(),
		settings: new Map(),
		groups: new Map(),
		identities: new Map(),
		keys: new Map(),
		sshConfigIdentities: [],
		hostChains: [],
		pfRules: [],
		snippets: [],
		tags: new Map(),
		tagHosts: []
	};
	for (const record of records) {
		switch (record.dbName) {
			case 'hosts':
				indexed.hosts.set(record.termiusId, record);
				break;
			case 'ssh_configs':
				indexed.sshConfigs.set(record.termiusId, record);
				break;
			case 'settings':
				indexed.settings.set(record.termiusId, record);
				// Newer Termius links settings to their ssh_config; older rows
				// use the same id. Index both so either shape resolves.
				{
					const linked = record.foreignKeys?.ssh_config;
					if (linked !== undefined) indexed.settings.set(linked, record);
				}
				break;
			case 'groups':
				indexed.groups.set(record.termiusId, record);
				break;
			case 'ssh_identities':
				indexed.identities.set(record.termiusId, record);
				break;
			case 'keys':
				indexed.keys.set(record.termiusId, record);
				break;
			case 'ssh_config_identities':
				indexed.sshConfigIdentities.push(record);
				break;
			case 'host_chains':
				indexed.hostChains.push(record);
				break;
			case 'pf_rules':
				indexed.pfRules.push(record);
				break;
			case 'snippets':
				indexed.snippets.push(record);
				break;
			case 'tags':
				indexed.tags.set(record.termiusId, record);
				break;
			case 'tag_hosts':
				indexed.tagHosts.push(record);
				break;
		}
	}
	return indexed;
}

/** The ssh_config → identity bridge, in both shapes Termius has used. */
function identitiesByConfig(indexed: Indexed): Map<number, TermiusRecord> {
	const byConfig = new Map<number, TermiusRecord>();
	for (const relation of indexed.sshConfigIdentities) {
		const configId = relation.foreignKeys?.ssh_config ?? number(relation.decrypted.ssh_config);
		const identityId = relation.foreignKeys?.identity ?? number(relation.decrypted.identity);
		if (configId === undefined || identityId === undefined) continue;
		const identity = indexed.identities.get(identityId);
		if (identity) byConfig.set(configId, identity);
	}
	// Older Termius stores the identity directly on the ssh_config row.
	for (const config of indexed.sshConfigs.values()) {
		const identityId = config.foreignKeys?.identity ?? number(config.decrypted.identity);
		if (identityId === undefined || byConfig.has(config.termiusId)) continue;
		const identity = indexed.identities.get(identityId);
		if (identity) byConfig.set(config.termiusId, identity);
	}
	return byConfig;
}

/** A key record with actual private material; visible auth rows are ignored. */
function keyOf(record: TermiusRecord | undefined): TermiusKey | null {
	if (!record) return null;
	const privateKey = text(record.decrypted.private_key);
	if (!privateKey) return null;
	return {
		id: record.termiusId,
		name: text(record.decrypted.label) || `Termius key ${record.termiusId}`,
		privateKey,
		publicKey: text(record.decrypted.public_key) || null,
		passphrase: text(record.decrypted.passphrase) || null
	};
}

function credentialFor(
	identity: TermiusRecord | undefined,
	key: TermiusRecord | undefined
): { username: string; auth: TermiusAuth } {
	const username =
		text(identity?.decrypted.username) || text(key?.decrypted.username) || '';
	const password =
		text(identity?.decrypted.password) || text(key?.decrypted.password) || null;
	const linked = keyOf(key);
	if (linked) return { username, auth: { type: 'key', keyId: linked.id, password } };
	if (password) return { username, auth: { type: 'password', password } };
	return { username, auth: { type: 'none' } };
}

function folderLabel(group: TermiusRecord): string {
	return text(group.decrypted.label) || `Group ${group.termiusId}`;
}

function buildFolders(indexed: Indexed): TermiusFolder[] {
	const folders: TermiusFolder[] = [];
	for (const group of indexed.groups.values()) {
		const parentId = group.foreignKeys?.parent_group ?? number(group.decrypted.parent_group);
		folders.push({
			eid: `g${group.termiusId}`,
			name: folderLabel(group),
			parentEid: parentId !== undefined ? `g${parentId}` : null
		});
	}
	return folders;
}

function tagsFor(hostId: number, indexed: Indexed): string[] {
	const tags: string[] = [];
	for (const relation of indexed.tagHosts) {
		const linkedHost = relation.foreignKeys?.host ?? number(relation.decrypted.host);
		if (linkedHost !== hostId) continue;
		const tagId = relation.foreignKeys?.tag ?? number(relation.decrypted.tag);
		if (tagId === undefined) continue;
		const tag = indexed.tags.get(tagId);
		const label =
			text(tag?.decrypted.label) ||
			text(tag?.decrypted.name) ||
			text(tag?.decrypted.tag);
		if (label && !tags.includes(label)) tags.push(label);
	}
	return tags;
}

function chainsByConfig(indexed: Indexed): Map<number, number[]> {
	const chains = new Map<number, number[]>();
	for (const chain of indexed.hostChains) {
		const configId = chain.foreignKeys?.ssh_config ?? number(chain.decrypted.ssh_config);
		const hops = (chain.foreignKeyArrays?.hosts_chain ?? []).filter((id) => id > 0);
		if (configId !== undefined && hops.length > 0) chains.set(configId, hops);
	}
	return chains;
}

function settingsFor(
	configId: number | undefined,
	indexed: Indexed,
	config: TermiusRecord | undefined
): Record<string, unknown> {
	if (configId !== undefined) {
		const settings = indexed.settings.get(configId);
		if (settings) return settings.decrypted;
	}
	return config?.decrypted ?? {};
}

export function parseTermiusSnapshot(snapshot: TermiusSnapshot): TermiusParseResult {
	if (snapshot?.version !== 1 || !Array.isArray(snapshot.records)) {
		return {
			ok: false,
			error: 'unsupported',
			detail: 'This is not a Termius snapshot from this version of Reach.'
		};
	}

	const indexed = indexRecords(snapshot.records);
	const identityByConfig = identitiesByConfig(indexed);
	const chainByConfig = chainsByConfig(indexed);

	const keys: TermiusKey[] = [];
	const keyIds = new Set<number>();
	for (const record of indexed.keys.values()) {
		const key = keyOf(record);
		if (key && !keyIds.has(key.id)) {
			keyIds.add(key.id);
			keys.push(key);
		}
	}

	const hosts: TermiusHost[] = [];
	for (const record of indexed.hosts.values()) {
		const address = text(record.decrypted.address);
		if (!address) continue;
		const configId = record.foreignKeys?.ssh_config ?? number(record.decrypted.ssh_config);
		const config = configId !== undefined ? indexed.sshConfigs.get(configId) : undefined;
		const settings = settingsFor(configId, indexed, config);
		const identity = configId !== undefined ? identityByConfig.get(configId) : undefined;
		const keyId = identity?.foreignKeys?.ssh_key ?? number(identity?.decrypted.ssh_key);
		const key = keyId !== undefined ? indexed.keys.get(keyId) : undefined;
		const credential = credentialFor(identity, key);
		const groupId = record.foreignKeys?.group ?? number(record.decrypted.group);
		const ports = [
			number(settings.port),
			number(config?.decrypted.port),
			number(record.decrypted.port),
			22
		];
		const port = ports.find((p): p is number => p !== undefined && p > 0 && p <= 65535) ?? 22;

		const host: TermiusHost = {
			id: String(record.termiusId),
			name: text(record.decrypted.label) || address,
			host: address,
			port,
			username: credential.username,
			folderEid: groupId !== undefined ? `g${groupId}` : null,
			tags: tagsFor(record.termiusId, indexed),
			auth: credential.auth,
			jumps: [],
			os: text(record.decrypted.os_name) || null,
			forwardAgent: boolean(settings.agent_forwarding) === true,
			env: environment(settings.env_variables),
			proxyCommand:
				text(settings.proxycommand) || text(config?.decrypted.proxycommand) || null
		};

		if (configId !== undefined) {
			for (const hopId of chainByConfig.get(configId) ?? []) {
				const hop = indexed.hosts.get(hopId);
				if (!hop) continue;
				const hopAddress = text(hop.decrypted.address);
				if (!hopAddress) continue;
				const hopConfigId =
					hop.foreignKeys?.ssh_config ?? number(hop.decrypted.ssh_config);
				const hopConfig =
					hopConfigId !== undefined ? indexed.sshConfigs.get(hopConfigId) : undefined;
				const hopSettings = settingsFor(hopConfigId, indexed, hopConfig);
				const hopIdentity =
					hopConfigId !== undefined ? identityByConfig.get(hopConfigId) : undefined;
				const hopKeyId =
					hopIdentity?.foreignKeys?.ssh_key ?? number(hopIdentity?.decrypted.ssh_key);
				const hopKey = hopKeyId !== undefined ? indexed.keys.get(hopKeyId) : undefined;
				const hopCredential = credentialFor(hopIdentity, hopKey);
				const hopPort =
					number(hopSettings.port) ??
					number(hopConfig?.decrypted.port) ??
					number(hop.decrypted.port) ??
					22;
				host.jumps.push({
					host: hopAddress,
					port: hopPort > 0 && hopPort <= 65535 ? hopPort : 22,
					username: hopCredential.username,
					auth: hopCredential.auth
				});
			}
		}

		hosts.push(host);
	}

	if (hosts.length === 0) {
		return {
			ok: false,
			error: 'no_hosts',
			detail: 'Termius has no saved hosts to import.'
		};
	}

	hosts.sort((a, b) => a.name.localeCompare(b.name));

	const snippets: TermiusSnippet[] = indexed.snippets
		.map((record) => {
			const command = text(record.decrypted.script);
			const firstLine = command.split('\n')[0]?.trim() ?? '';
			return {
				id: record.termiusId,
				name:
					text(record.decrypted.label) ||
					(firstLine.length > 40 ? `${firstLine.slice(0, 37)}…` : firstLine) ||
					`Snippet ${record.termiusId}`,
				command
			};
		})
		.filter((snippet) => snippet.command.length > 0);

	return {
		ok: true,
		data: {
			source: snapshot.source,
			folders: buildFolders(indexed),
			hosts,
			keys,
			snippets,
			portForwardingRules: indexed.pfRules.length
		}
	};
}

/** The full path of a Termius group, "Perso / VPS", for the dialog. */
export function termiusFolderPath(eid: string | null, folders: TermiusFolder[]): string {
	if (!eid) return '';
	const parts: string[] = [];
	let current = folders.find((folder) => folder.eid === eid);
	const seen = new Set<string>();
	while (current && !seen.has(current.eid)) {
		seen.add(current.eid);
		parts.unshift(current.name);
		current = current.parentEid
			? folders.find((folder) => folder.eid === current?.parentEid)
			: undefined;
	}
	return parts.join(' / ');
}

/** A host already saved for the same machine and user. */
export function findExistingTermiusHost(
	host: TermiusHost,
	sessions: SessionConfig[]
): SessionConfig | undefined {
	const address = host.host.toLowerCase();
	return sessions.find(
		(session) =>
			(session.kind ?? 'ssh') === 'ssh' &&
			session.host.toLowerCase() === address &&
			session.port === host.port &&
			session.username === host.username
	);
}

/** A folder already in the vault, so a second import does not duplicate it. */
export function findTermiusFolder(
	name: string,
	parentId: string | null,
	vaultId: string | null,
	folders: Folder[]
): Folder | undefined {
	return folders.find(
		(folder) =>
			folder.name === name &&
			(folder.parent_id ?? null) === parentId &&
			(folder.vault_id ?? null) === vaultId
	);
}
