import { invoke } from '@tauri-apps/api/core';

/** Android only: keep Reach running in the background while `count` sessions are open. */
export async function androidKeepSessions(count: number, channelName: string, text: string): Promise<void> {
	await invoke('android_keep_sessions', { count, channelName, text });
}
