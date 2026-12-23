/**
 * The shells offered for new local terminals, and the setting's stored value.
 *
 * A value is a program name the backend looks up on PATH (`cmd`, `zsh`), or
 * '' for the system's own default ($SHELL, or PowerShell on Windows). Names,
 * not paths: zsh is not in /bin everywhere, and a name the machine does not
 * have falls back to the default instead of failing the tab.
 */

export interface ShellOption {
	label: string;
	value: string;
}

export const SYSTEM_SHELL = '';

const WINDOWS_SHELLS: ShellOption[] = [
	{ label: 'PowerShell', value: 'powershell' },
	{ label: 'PowerShell 7', value: 'pwsh' },
	{ label: 'Command Prompt', value: 'cmd' }
];

const UNIX_SHELLS: ShellOption[] = [
	{ label: 'Bash', value: 'bash' },
	{ label: 'Zsh', value: 'zsh' },
	{ label: 'Fish', value: 'fish' }
];

/** The choices for this platform, after the system default. */
export function shellChoices(windows: boolean): ShellOption[] {
	return windows ? WINDOWS_SHELLS : UNIX_SHELLS;
}

/**
 * A stored value as this platform understands it.
 *
 * The setting used to be saved but never used (#195), and every install
 * stored '/bin/bash' whether or not anyone chose it; on a Mac with zsh as
 * the login shell, honouring it now would quietly change shells. So that
 * value means the system default, as it always has in practice. Paths from
 * the old list become names, and a value from another platform (a backup
 * made on Windows, restored on Linux) is dropped.
 */
export function normalizeShell(value: unknown, windows: boolean): string {
	if (typeof value !== 'string') return SYSTEM_SHELL;
	let name = value.trim();
	if (name === '/bin/bash') return SYSTEM_SHELL;
	if (name === '/bin/zsh') name = 'zsh';
	const lower = name.toLowerCase();
	if (lower === 'cmd.exe') name = 'cmd';
	else if (lower === 'powershell.exe') name = 'powershell';
	else if (lower === 'pwsh.exe') name = 'pwsh';
	return shellChoices(windows).some((s) => s.value === name) ? name : SYSTEM_SHELL;
}
