/**
 * Tests the WebGL atlas repair and the renderer choice (src/lib/terminal/webgl.ts).
 *
 * The atlas below is transcribed from @xterm/addon-webgl 0.19.0: page
 * versions and the merge in src/TextureAtlas.ts (_createNewPage,
 * _mergePages, _deletePage) and the upload check in src/GlyphRenderer.ts
 * (render, _bindAtlasPageTexture). The first test reproduces a slot that is
 * never uploaded again after a merge, the garbled glyphs users saw, and the
 * rest show the repair ends it. If an addon upgrade changes those methods,
 * re-transcribe them first; the bundle checks at the end catch renamed
 * private fields, which would turn the repair into a no-op.
 *
 * Run: node scripts/webgl-atlas-test.mjs
 */
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { keepAtlasInStep, webglWanted, hasHardwareWebgl } from '../src/lib/terminal/webgl.ts';

let failures = 0;
const check = (name, cond, extra = '') => {
	if (cond) console.log(`  PASS  ${name}`);
	else {
		failures++;
		console.log(`  FAIL  ${name}${extra ? '\n        ' + extra : ''}`);
	}
};
const section = (s) => console.log(`\n${s}`);

class Emitter {
	#listeners = new Set();
	event = (fn) => {
		this.#listeners.add(fn);
		return { dispose: () => this.#listeners.delete(fn) };
	};
	fire(value) {
		for (const fn of [...this.#listeners]) fn(value);
	}
	get size() {
		return this.#listeners.size;
	}
}

let canvasId = 0;
class Page {
	version = 0;
	canvas = { id: ++canvasId };
	constructor(version = 0) {
		this.version = version;
	}
}

/** TextureAtlas, the page bookkeeping only. */
class Atlas {
	pages = [];
	onAdd = new Emitter();
	onRemove = new Emitter();
	constructor(maxAtlasPages) {
		this.maxAtlasPages = maxAtlasPages;
	}
	/** Merges the first four pages, as _createNewPage does once the atlas is full. */
	createNewPage(merging = this.pages.slice(0, 4)) {
		if (this.pages.length >= Math.max(4, this.maxAtlasPages)) {
			const indexes = merging.map((p) => this.pages.indexOf(p)).sort((a, b) => a - b);
			const merged = new Page();
			for (const p of merging) this.onRemove.fire(p.canvas);
			merged.version++;
			for (let i = indexes.length - 1; i >= 0; i--) this.#deletePage(indexes[i]);
			this.pages.push(merged);
			this.onAdd.fire(merged.canvas);
		}
		const page = new Page();
		this.pages.push(page);
		this.onAdd.fire(page.canvas);
		return page;
	}
	#deletePage(index) {
		this.pages.splice(index, 1);
		for (let j = index; j < this.pages.length; j++) this.pages[j].version++;
	}
}

/** GlyphRenderer, the textures and the upload check. */
class GlyphRenderer {
	_atlasTextures = [];
	constructor(atlas) {
		this._atlas = atlas;
		for (let i = 0; i < atlas.maxAtlasPages; i++) this._atlasTextures[i] = { version: -1, picture: null };
	}
	render() {
		for (let i = 0; i < this._atlas.pages.length; i++) {
			if (this._atlas.pages[i].version !== this._atlasTextures[i].version) {
				this._atlasTextures[i].picture = this._atlas.pages[i].canvas;
				this._atlasTextures[i].version = this._atlas.pages[i].version;
			}
		}
	}
	/** Slots whose texture shows a different page than the one there now. */
	staleSlots() {
		return this._atlas.pages.flatMap((p, i) => (this._atlasTextures[i].picture === p.canvas ? [] : [i]));
	}
}

/** The addon as keepAtlasInStep sees it: public events, private renderer. */
function fakeAddon(atlas, glyphRenderer) {
	const onAdd = new Emitter();
	const onRemove = new Emitter();
	atlas.onAdd.event((c) => onAdd.fire(c));
	atlas.onRemove.event((c) => onRemove.fire(c));
	return {
		onAddTextureAtlasCanvas: onAdd.event,
		onRemoveTextureAtlasCanvas: onRemove.event,
		_renderer: { _glyphRenderer: { value: glyphRenderer } },
		listeners: () => onAdd.size + onRemove.size
	};
}

/**
 * A full atlas whose merge lands a page in a slot holding the same version.
 * Pages 4 and 5 move down four slots and gain four versions, so 4 (at 7)
 * arrives at slot 0 as 11, which the texture already holds from page 0.
 */
function fullAtlas() {
	const atlas = new Atlas(6);
	for (const v of [11, 3, 9, 5, 7, 2]) atlas.pages.push(new Page(v));
	return atlas;
}

section('the bug, as the addon has it');
{
	const atlas = fullAtlas();
	const glyphs = new GlyphRenderer(atlas);
	glyphs.render();
	check('all slots uploaded before the merge', glyphs.staleSlots().length === 0);
	atlas.createNewPage();
	glyphs.render();
	const stale = glyphs.staleSlots();
	check('a moved page is not uploaded again (reproduces the garbling)', stale.includes(0), `stale: ${JSON.stringify(stale)}`);
}

section('with the repair');
{
	const atlas = fullAtlas();
	const glyphs = new GlyphRenderer(atlas);
	const addon = fakeAddon(atlas, glyphs);
	const fix = keepAtlasInStep(addon);
	glyphs.render();
	atlas.createNewPage();
	glyphs.render();
	check('every slot shows its page after a merge', glyphs.staleSlots().length === 0, `stale: ${JSON.stringify(glyphs.staleSlots())}`);

	for (let n = 0; n < 50; n++) {
		const fresh = atlas.pages.at(-1);
		fresh.version += 1 + (n % 7);
		glyphs.render();
		atlas.createNewPage();
		glyphs.render();
	}
	check('still in step after fifty more pages and merges', glyphs.staleSlots().length === 0);

	fix.dispose();
	check('dispose lets go of both events', addon.listeners() === 0);
}

section('two terminals sharing one atlas');
{
	const atlas = fullAtlas();
	const a = new GlyphRenderer(atlas);
	const b = new GlyphRenderer(atlas);
	keepAtlasInStep(fakeAddon(atlas, a));
	keepAtlasInStep(fakeAddon(atlas, b));
	a.render();
	b.render();
	atlas.createNewPage();
	a.render();
	b.render();
	check('both renderers re-upload', a.staleSlots().length === 0 && b.staleSlots().length === 0);
}

section('when the internals are not there');
{
	const warnings = [];
	const warn = console.warn;
	console.warn = (...args) => warnings.push(args.join(' '));
	try {
		const between = new Atlas(6);
		const addon = fakeAddon(between, undefined);
		keepAtlasInStep(addon);
		between.createNewPage();
		check('no glyph renderer between contexts: quiet', warnings.length === 0);

		const renamed = new Atlas(6);
		const other = fakeAddon(renamed, undefined);
		other._renderer = { _glyphs: {} };
		keepAtlasInStep(other);
		renamed.createNewPage();
		renamed.createNewPage();
		check('a renamed field: no throw, one warning', warnings.length === 1, JSON.stringify(warnings));
	} catch (e) {
		check('a renamed field: no throw', false, String(e));
	} finally {
		console.warn = warn;
	}
}

section('renderer choice');
{
	let probes = 0;
	globalThis.document = {
		createElement: () => ({
			getContext: (kind, opts) => {
				probes++;
				return kind === 'webgl2' && opts?.failIfMajorPerformanceCaveat ? null : {};
			}
		})
	};
	check("'off' never loads WebGL", webglWanted('off') === false);
	check("'on' always loads WebGL", webglWanted('on') === true);
	check("'auto' declines a software-only WebGL2", webglWanted('auto') === false);
	check('an unknown value behaves as auto', webglWanted('fast') === false);
	hasHardwareWebgl();
	check('the GPU is probed once', probes === 1, `probes: ${probes}`);
	delete globalThis.document;
}

section('the bundled addon still has what the repair reaches into');
{
	const require = createRequire(import.meta.url);
	const pkg = JSON.parse(readFileSync(require.resolve('@xterm/addon-webgl/package.json'), 'utf8'));
	const bundle = readFileSync(require.resolve(`@xterm/addon-webgl/${pkg.module}`), 'utf8');
	check('addon version is the one transcribed', pkg.version === '0.19.0', `found ${pkg.version}`);
	check('WebglAddon keeps its renderer in _renderer', /this\._renderer=this\._register\(new /.test(bundle));
	check('the renderer holds the glyph renderer in _glyphRenderer.value', /this\._glyphRenderer\.value\]=this\._initializeWebGLState\(\)/.test(bundle));
	check('render uploads by comparing _atlasTextures[i].version', /\.pages\[(\w)\]\.version!==this\._atlasTextures\[\1\]\.version&&this\._bindAtlasPageTexture/.test(bundle));
	check('an upload records the page version', /this\._atlasTextures\[(\w)\]\.version=\w+\.pages\[\1\]\.version/.test(bundle));
	check('the addon forwards both atlas canvas events', /onAddTextureAtlasCanvas/.test(bundle) && /onRemoveTextureAtlasCanvas/.test(bundle));
}

console.log(failures ? `\n${failures} failed` : '\nall passed');
process.exit(failures ? 1 : 0);
