import { invoke } from '@tauri-apps/api/core';
import type { TermiusSecret, TermiusSecretRef, TermiusSnapshot } from '#lib/sessions/termius-import.js';

/**
 * Read and decrypt Termius's local database.
 *
 * There is no first-party export, so the scan is the only source. It reads the
 * IndexedDB copy (LevelDB or SQLite, whichever this Chromium wrote), decrypts
 * each field with the master key from the OS credential store, and returns the
 * rows for the import dialog to join, without the secrets in them.
 */
export async function termiusScan(): Promise<TermiusSnapshot> {
	return invoke<TermiusSnapshot>('termius_scan');
}

/** The secrets of the rows being imported, read from Termius again. */
export async function termiusSecrets(rows: TermiusSecretRef[]): Promise<TermiusSecret[]> {
	return invoke<TermiusSecret[]>('termius_secrets', { rows });
}
