import { invoke } from '@tauri-apps/api/core';

export async function ptySpawn(
	id: string,
	shell?: string,
	cols?: number,
	rows?: number,
	/** Arguments for `shell`, each one word; no shell parses them. */
	args?: string[],
	/** The shell chosen in Settings, used when `shell` is not given. One
	 *  this machine does not have gives the system default instead. */
	preferred?: string
): Promise<string> {
	return invoke<string>('pty_spawn', {
		id,
		shell: shell ?? null,
		preferred: preferred || null,
		args: args ?? null,
		cols: cols ?? 80,
		rows: rows ?? 24
	});
}

export async function ptyWrite(id: string, data: number[]): Promise<void> {
	return invoke('pty_write', { id, data });
}

export async function ptyResize(id: string, cols: number, rows: number): Promise<void> {
	return invoke('pty_resize', { id, cols, rows });
}

export async function ptyClose(id: string): Promise<void> {
	return invoke('pty_close', { id });
}
