/**
 * Tests the fix for IBus commits being sent more than once (issue #197).
 *
 * The composition helper below is transcribed from @xterm/xterm 6.0.0's
 * src/browser/input/CompositionHelper.ts, the parts this path reaches, so the
 * first test genuinely reproduces the repeated text and the rest prove the fix
 * stops it. If an xterm upgrade changes those methods, re-transcribe them here
 * first; a green run against a stale replica would mean nothing.
 *
 * The event sequence is the one WebKitGTK produced under Wayland with IBus,
 * captured from a bare xterm page with no Reach code:
 *
 *     keydown 229 → beforeinput/input insertFromComposition → compositionend
 *
 * with no compositionstart, and a typed space held in the textarea as U+00A0.
 *
 * Run: node --import ./scripts/resolve-lib.mjs scripts/ime-commit-test.mjs
 */
import { installCommitOnlyCompositionFix } from '../src/lib/terminal/commit-only-composition.ts';
let failures = 0;
const check = (name, cond, extra = '') => {
	if (cond) console.log(`  PASS  ${name}`);
	else {
		failures++;
		console.log(`  FAIL  ${name}${extra ? '\n        ' + extra : ''}`);
	}
};
const section = (s) => console.log(`\n${s}`);
const tick = () => new Promise((r) => setTimeout(r, 0));
/**
 * A textarea with the one part of DOM dispatch that matters here: at the
 * target, capture listeners run before bubble ones, and
 * stopImmediatePropagation stops the rest.
 */
class FakeTextarea {
	value = '';
	selectionStart = 0;
	selectionEnd = 0;
	#listeners = [];
	addEventListener(type, fn, capture = false) {
		this.#listeners.push({ type, fn, capture: Boolean(capture) });
	}
	removeEventListener(type, fn, capture = false) {
		this.#listeners = this.#listeners.filter(
			(l) => !(l.type === type && l.fn === fn && l.capture === Boolean(capture))
		);
	}
	setSelectionRange(start, end) {
		this.selectionStart = start;
		this.selectionEnd = end;
	}
	listenerCount() {
		return this.#listeners.length;
	}
	dispatch(type, props = {}) {
		let stopped = false;
		const event = { type, ...props, stopImmediatePropagation: () => { stopped = true; } };
		const ordered = [...this.#listeners.filter((l) => l.capture), ...this.#listeners.filter((l) => !l.capture)];
		for (const l of ordered) {
			if (l.type !== type) continue;
			l.fn(event);
			if (stopped) break;
		}
	}
}
/** xterm 6.0.0's terminal, reduced to the listeners `open()` attaches here. */
function makeTerminal() {
	const sent = [];
	const textarea = new FakeTextarea();
	const triggerDataEvent = (d) => sent.push(d);
	// CompositionHelper, transcribed.
	const helper = {
		_isComposing: false,
		_isSendingComposition: false,
		_compositionPosition: { start: 0, end: 0 },
		_dataAlreadySent: '',
		compositionstart() {
			this._isComposing = true;
			this._compositionPosition.start = textarea.value.length;
			this._dataAlreadySent = '';
		},
		compositionupdate() {
			setTimeout(() => { this._compositionPosition.end = textarea.value.length; }, 0);
		},
		compositionend() {
			this._finalizeComposition(true);
		},
		keydown(ev) {
			if (this._isComposing || this._isSendingComposition) {
				if (ev.keyCode === 20 || ev.keyCode === 229) return false;
				if (ev.keyCode === 16 || ev.keyCode === 17 || ev.keyCode === 18) return false;
				this._finalizeComposition(false);
			}
			if (ev.keyCode === 229) {
				this._handleAnyTextareaChanges();
				return false;
			}
			return true;
		},
		_finalizeComposition(waitForPropagation) {
			this._isComposing = false;
			if (!waitForPropagation) {
				this._isSendingComposition = false;
				triggerDataEvent(textarea.value.substring(this._compositionPosition.start, this._compositionPosition.end));
			} else {
				const pos = { start: this._compositionPosition.start, end: this._compositionPosition.end };
				this._isSendingComposition = true;
				setTimeout(() => {
					if (this._isSendingComposition) {
						this._isSendingComposition = false;
						pos.start += this._dataAlreadySent.length;
						const input = this._isComposing
							? textarea.value.substring(pos.start, this._compositionPosition.start)
							: textarea.value.substring(pos.start);
						if (input.length > 0) triggerDataEvent(input);
					}
				}, 0);
			}
		},
		_handleAnyTextareaChanges() {
			const oldValue = textarea.value;
			setTimeout(() => {
				if (!this._isComposing) {
					const newValue = textarea.value;
					const diff = newValue.replace(oldValue, '');
					this._dataAlreadySent = diff;
					if (newValue.length > oldValue.length) triggerDataEvent(diff);
					else if (newValue.length < oldValue.length) triggerDataEvent('\x7f');
					else if (newValue.length === oldValue.length && newValue !== oldValue) triggerDataEvent(newValue);
				}
			}, 0);
		}
	};
	// The listeners CoreBrowserTerminal attaches, with the same phases.
	textarea.addEventListener('keydown', (ev) => helper.keydown(ev), true);
	textarea.addEventListener('compositionstart', () => helper.compositionstart());
	textarea.addEventListener('compositionupdate', (ev) => helper.compositionupdate(ev));
	textarea.addEventListener('compositionend', () => helper.compositionend());
	// _inputEvent only takes insertText, so the commits below pass it by.
	textarea.addEventListener('input', () => {}, true);
	const term = { textarea, input: (d) => sent.push(d) };
	return { term, textarea, sent };
}
/** One key as WebKitGTK delivers it with IBus. A space is stored as U+00A0. */
async function commitKey(textarea, ch) {
	textarea.dispatch('keydown', { key: 'Unidentified', keyCode: 229 });
	textarea.dispatch('beforeinput', { inputType: 'insertFromComposition', data: ch });
	const stored = ch === ' ' ? '\u00a0' : ch;
	const at = textarea.selectionStart;
	textarea.value = textarea.value.slice(0, at) + stored + textarea.value.slice(textarea.selectionEnd);
	textarea.setSelectionRange(at + 1, at + 1);
	textarea.dispatch('input', { inputType: 'insertFromComposition', data: ch });
	textarea.dispatch('compositionend', { data: ch });
	await tick();
	await tick();
}
async function type(textarea, text) {
	for (const ch of text) await commitKey(textarea, ch);
}
const TYPED = 'sudo sudo sudo';
section('Without the fix: reproduces the bug');
{
	const { textarea, sent } = makeTerminal();
	await type(textarea, TYPED);
	const out = sent.join('');
	check('text is sent more than once', out !== TYPED && out.length > TYPED.length, `got ${JSON.stringify(out)}`);
}
section('With the fix');
{
	const { term, textarea, sent } = makeTerminal();
	installCommitOnlyCompositionFix(term, { isWebKitEngine: () => true });
	await type(textarea, TYPED);
	check('each key is sent exactly once', sent.join('') === TYPED, `got ${JSON.stringify(sent.join(''))}`);
	check('one data event per key', sent.length === TYPED.length, `got ${sent.length}`);
	check('a space goes out as a space, not U+00A0', !sent.join('').includes('\u00a0'));
	check('the textarea is left as it was', textarea.value === '', `got ${JSON.stringify(textarea.value)}`);
}
section('A real composition is left to xterm');
{
	const { term, textarea, sent } = makeTerminal();
	installCommitOnlyCompositionFix(term, { isWebKitEngine: () => true });
	// 你 typed through an input method: start, preedit, commit, end.
	textarea.dispatch('compositionstart', {});
	textarea.dispatch('keydown', { key: 'Process', keyCode: 229 });
	textarea.value = 'n';
	textarea.dispatch('compositionupdate', { data: 'n' });
	await tick();
	textarea.dispatch('beforeinput', { inputType: 'insertFromComposition', data: '你' });
	textarea.value = '你';
	textarea.dispatch('input', { inputType: 'insertFromComposition', data: '你' });
	textarea.dispatch('compositionend', { data: '你' });
	await tick();
	await tick();
	check('the composed character is sent once, by xterm', sent.join('') === '你', `got ${JSON.stringify(sent)}`);
	check('the textarea keeps the composed text, as xterm expects', textarea.value === '你');
}
section('Off WebKit and after removal');
{
	const { term, textarea } = makeTerminal();
	const before = textarea.listenerCount();
	installCommitOnlyCompositionFix(term, { isWebKitEngine: () => false });
	check('installs nothing off WebKit', textarea.listenerCount() === before);
	const dispose = installCommitOnlyCompositionFix(term, { isWebKitEngine: () => true });
	dispose();
	check('removing it takes every listener off', textarea.listenerCount() === before);
}
console.log(failures ? `\n${failures} failed` : '\nAll passed');
process.exit(failures ? 1 : 0);
