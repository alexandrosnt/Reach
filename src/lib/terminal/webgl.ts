/**
 * When the terminal draws with WebGL, and one repair to the WebGL renderer.
 */
import type { WebglAddon } from '@xterm/addon-webgl';

/** The terminal's renderer setting: as VS Code's terminal.integrated.gpuAcceleration. */
export type GpuAcceleration = 'auto' | 'on' | 'off';

export const GPU_ACCELERATION: readonly GpuAcceleration[] = ['auto', 'on', 'off'];

let hardware: boolean | undefined;

/**
 * Whether WebGL2 here runs on a GPU, not in software.
 *
 * Some Linux systems (a VM, an old or unsupported GPU, a driver WebKitGTK
 * does not get along with) hand out a WebGL context that is software
 * rendered, or that draws nothing at all: the terminal stays blank while the
 * rest of the window works (#192). The browser says so up front when asked
 * with failIfMajorPerformanceCaveat. The DOM renderer is the better choice
 * there in any case. Asked once; the probe's context is let go at once,
 * since a page only gets a handful.
 */
export function hasHardwareWebgl(): boolean {
	if (hardware !== undefined) return hardware;
	hardware = false;
	try {
		const canvas = document.createElement('canvas');
		const gl = canvas.getContext('webgl2', { failIfMajorPerformanceCaveat: true });
		if (gl) {
			hardware = true;
			gl.getExtension('WEBGL_lose_context')?.loseContext();
		}
	} catch {
		hardware = false;
	}
	return hardware;
}

/** Whether a terminal should load the WebGL renderer, for the setting. */
export function webglWanted(mode: string | undefined): boolean {
	if (mode === 'off') return false;
	if (mode === 'on') return true;
	return hasHardwareWebgl();
}

interface Disposable {
	dispose(): void;
}

/** The slice of the addon's private state the repair below touches. */
interface WebglInternals {
	_renderer?: { _glyphRenderer?: { value?: { _atlasTextures?: unknown } } };
}

let warned = false;

/**
 * Re-upload every atlas page after the atlas changes shape.
 *
 * The glyph atlas is shared by every terminal with the same font and
 * colours. Each renderer copies its pages to the GPU, and copies a page
 * again only when the page's version differs from the copy's. But a version
 * counts changes to one page, not the slot: when the atlas merges pages it
 * moves the rest down a slot, and a page can arrive in a slot holding the
 * same number as the page that was there. That slot is not uploaded again,
 * and glyphs from the moved page are drawn from the old picture: letters
 * turn to fragments of other letters. CJK text, which fills pages quickly,
 * shows it soonest.
 *
 * Pages only move when one is added or removed, and the addon says when.
 * Marking every copy out of date then costs one upload per page and makes
 * the next frame draw from the right pictures. The addon's private field
 * names are checked; if a release renames them this does nothing and says
 * so once, and scripts/webgl-atlas-test.mjs fails.
 */
export function keepAtlasInStep(addon: WebglAddon): Disposable {
	const notFound = () => {
		if (warned) return;
		warned = true;
		console.warn('[Terminal] WebGL atlas repair: renderer internals not found, skipped');
	};
	const invalidate = () => {
		// Only a live renderer passes these events on, so a missing piece is
		// a renamed field, except the glyph renderer between two contexts.
		const holder = (addon as unknown as WebglInternals)._renderer?._glyphRenderer;
		if (!holder || typeof holder !== 'object') return notFound();
		if (holder.value === undefined) return;
		const textures = holder.value._atlasTextures;
		if (!Array.isArray(textures)) return notFound();
		for (const texture of textures) {
			if (texture && typeof texture === 'object' && typeof texture.version === 'number') {
				texture.version = -1;
			}
		}
	};
	const added = addon.onAddTextureAtlasCanvas(invalidate);
	const removed = addon.onRemoveTextureAtlasCanvas(invalidate);
	return {
		dispose() {
			added.dispose();
			removed.dispose();
		}
	};
}
