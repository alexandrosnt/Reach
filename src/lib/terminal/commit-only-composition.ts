/**
 * Stopping text typed through an input method on Linux from being sent again.
 *
 * Issue #197. On Linux under Wayland with IBus, typing `sudo` a few times
 * reached the shell as `sudo sudo suudo sudo sududo ...`. It reproduces in a
 * bare xterm page in a WebKitGTK window with no Reach code, and goes away
 * when the app is started with `GTK_IM_MODULE=gtk-im-context-simple`, which
 * takes IBus out of the path.
 *
 * With IBus, WebKitGTK delivers every ordinary key as a one-shot commit from
 * the input method, never as plain typing:
 *
 *     keydown         key="Unidentified" keyCode=229
 *     beforeinput     inputType="insertFromComposition" data="u"
 *     input           inputType="insertFromComposition" data="u"
 *     compositionend  data="u"
 *
 * There is no `compositionstart`. xterm's two paths for this both fire:
 *
 *   - The 229 keydown runs `_handleAnyTextareaChanges`, which snapshots the
 *     textarea and a macrotask later sends what grew: `u`. Correct.
 *   - `compositionend` runs `_finalizeComposition`, which sends the textarea
 *     from the composition's start position onwards. That position is only
 *     set by `compositionstart`, which never came, so it is still 0 and the
 *     whole textarea goes out minus what the first path sent: `udo`, then
 *     `udo sudo`, and so on.
 *
 * A space makes it worse: the textarea holds it as U+00A0, the snapshot no
 * longer matches, and the first path sends the whole textarea as well.
 *
 * So for exactly this shape, a commit with no composition around it, this
 * takes the text from the event, sends it with the public `term.input()`,
 * puts the textarea back as it was so xterm's snapshot sees no change, and
 * keeps the trailing `compositionend` from reaching xterm. A real
 * composition (Chinese, Japanese, Korean, dead keys through IBus) opens with
 * `compositionstart` and is left entirely to xterm.
 *
 * Public API and DOM events only. Listeners are on the textarea in the
 * capture phase, which at the target runs before xterm's own
 * `compositionend` listener (a bubble-phase one).
 */
import { isWebKit } from '#lib/platform.js';
/** Just enough of xterm's Terminal to install against, so tests need no DOM. */
interface TerminalLike {
	textarea?: HTMLTextAreaElement | null;
	input(data: string, wasUserInput?: boolean): void;
}
export interface CommitOnlyCompositionOptions {
	/** Which engine we are on. Injectable so tests can drive both sides. */
	isWebKitEngine?: () => boolean;
}
const COMMIT = 'insertFromComposition';
/**
 * Install on one terminal, after `term.open()` so the textarea exists.
 * Returns the function that removes it again. A no-op off WebKit, where this
 * event shape does not occur.
 */
export function installCommitOnlyCompositionFix(
	term: TerminalLike,
	{ isWebKitEngine = isWebKit }: CommitOnlyCompositionOptions = {}
): () => void {
	const textarea = term.textarea;
	if (!isWebKitEngine() || !textarea) return () => {};
	/** A `compositionstart` was seen and its `compositionend` has not come. */
	let composing = false;
	/** The textarea as it was before a commit we are about to take over. */
	let before: { value: string; start: number; end: number } | null = null;
	/** A commit was sent by us; its trailing `compositionend` is owed. */
	let owedEnd = false;
	const onCompositionStart = (): void => {
		composing = true;
		before = null;
		owedEnd = false;
	};
	const onBeforeInput = (event: InputEvent): void => {
		before =
			!composing && event.inputType === COMMIT && event.data
				? { value: textarea.value, start: textarea.selectionStart, end: textarea.selectionEnd }
				: null;
	};
	const onInput = (event: InputEvent): void => {
		const saved = before;
		before = null;
		if (!saved || composing || event.inputType !== COMMIT || !event.data) return;
		// Undo the insertion so xterm's deferred textarea diff finds nothing
		// new, then send the text once, ourselves.
		textarea.value = saved.value;
		textarea.setSelectionRange(saved.start, saved.end);
		owedEnd = true;
		term.input(event.data, true);
	};
	const onCompositionEnd = (event: CompositionEvent): void => {
		if (owedEnd) {
			// Ours: xterm would resend the textarea from a stale start.
			owedEnd = false;
			event.stopImmediatePropagation();
			return;
		}
		composing = false;
	};
	const reset = (): void => {
		composing = false;
		before = null;
		owedEnd = false;
	};
	const listeners = [
		['compositionstart', onCompositionStart],
		['beforeinput', onBeforeInput],
		['input', onInput],
		['compositionend', onCompositionEnd],
		['blur', reset]
	] as const;
	for (const [type, fn] of listeners) textarea.addEventListener(type, fn as EventListener, true);
	return () => {
		for (const [type, fn] of listeners) textarea.removeEventListener(type, fn as EventListener, true);
		reset();
	};
}
