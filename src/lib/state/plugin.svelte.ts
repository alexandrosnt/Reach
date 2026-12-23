import {
	pluginList,
	pluginLoad,
	pluginLoadSaved,
	pluginSetConfig,
	pluginUnload,
	type PluginInfo,
	type PluginManifest,
	type PluginUiState
} from '#lib/ipc/plugin.js';

let plugins = $state<PluginInfo[]>([]);
let discoveredManifests = $state<PluginManifest[]>([]);
let activePluginId = $state<string | null>(null);
let pluginUiStates = $state<Map<string, PluginUiState>>(new Map());
let loading = $state(false);
let error = $state<string | null>(null);

export function getPlugins(): PluginInfo[] {
	return plugins;
}
export function setPlugins(list: PluginInfo[]): void {
	plugins = list;
}

/** Start the plugins the user turned on. Call once the vault is unlocked. */
export async function loadSavedPlugins(): Promise<void> {
	try {
		plugins = await pluginLoadSaved();
	} catch (err) {
		console.error('Failed to load plugins:', err);
	}
}

/**
 * Turn a plugin on, granting what its manifest asks for, or off. The setting
 * is saved first, since loading reads it; a plugin that is off stays listed.
 */
export async function setPluginEnabled(plugin: PluginInfo, enabled: boolean): Promise<void> {
	const id = plugin.manifest.id;
	await pluginSetConfig({
		id,
		enabled,
		grantedPermissions: enabled ? plugin.manifest.permissions : []
	});
	await pluginUnload(id);
	await pluginLoad(id);
	plugins = await pluginList();
}

export function getDiscoveredManifests(): PluginManifest[] {
	return discoveredManifests;
}
export function setDiscoveredManifests(list: PluginManifest[]): void {
	discoveredManifests = list;
}

export function getActivePluginId(): string | null {
	return activePluginId;
}
export function setActivePluginId(id: string | null): void {
	activePluginId = id;
}

export function getPluginUiStates(): Map<string, PluginUiState> {
	return pluginUiStates;
}
export function setPluginUiState(pluginId: string, state: PluginUiState): void {
	pluginUiStates = new Map(pluginUiStates).set(pluginId, state);
}
export function removePluginUiState(pluginId: string): void {
	const next = new Map(pluginUiStates);
	next.delete(pluginId);
	pluginUiStates = next;
}

export function getLoading(): boolean {
	return loading;
}
export function setLoading(val: boolean): void {
	loading = val;
}

export function getError(): string | null {
	return error;
}
export function setError(msg: string | null): void {
	error = msg;
}
