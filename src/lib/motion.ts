/**
 * Exits for Svelte's out: directive, to pair with the CSS entrances.
 *
 * A dialog that eases in and then vanishes reads as a glitch, so surfaces
 * leave the way they came, a little faster: an exit is something the person
 * has already decided on. Svelte's transitions are not covered by the
 * prefers-reduced-motion rule in app.css, so they check it themselves.
 */
import { cubicIn } from 'svelte/easing';
import type { TransitionConfig } from 'svelte/transition';

export const EXIT_MS = 140;
/** Menus are opened and closed far more often than dialogs, so go quicker. */
export const MENU_EXIT_MS = 100;

/** The system asks for less motion. Read each time, so a change applies at once. */
export function reducedMotion(): boolean {
	return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/** A duration, or 0 when less motion is asked for (for animate:flip and the like). */
export function motionMs(ms: number): number {
	return reducedMotion() ? 0 : ms;
}

/** Fade out: for backdrops and anything that should not move. */
export function fadeAway(_node: Element, { duration = EXIT_MS } = {}): TransitionConfig {
	if (reducedMotion()) return { duration: 0 };
	return { duration, easing: cubicIn, css: (t) => `opacity: ${t}` };
}

/** Fade out while settling back slightly: for dialogs, the reverse of their scale-in. */
export function settleAway(_node: Element, { duration = EXIT_MS, scale = 0.97 } = {}): TransitionConfig {
	if (reducedMotion()) return { duration: 0 };
	return {
		duration,
		easing: cubicIn,
		css: (t) => `opacity: ${t}; transform: scale(${scale + (1 - scale) * t})`
	};
}
