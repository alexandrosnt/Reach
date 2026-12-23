<script lang="ts">
	// Transparent full-viewport layer rendered behind an open context menu (the
	// menu sits at z-index 1000, this at 999). A click anywhere outside the menu
	// lands here instead of on the content below, so it dismisses the menu and is
	// fully consumed — it never activates whatever was under the cursor.
	import { fadeAway, MENU_EXIT_MS } from '#lib/motion.js';

	let { onclose }: { onclose: () => void } = $props();
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<!-- It leaves with its menu so Svelte marks it inert for the menu's fade:
     a click in that moment goes through to what is under it. -->
<div
	out:fadeAway|global={{ duration: MENU_EXIT_MS }}
	class="context-backdrop"
	aria-hidden="true"
	onclick={(e) => {
		e.stopPropagation();
		onclose();
	}}
	oncontextmenu={(e) => {
		e.preventDefault();
		e.stopPropagation();
		onclose();
	}}
></div>

<style>
	.context-backdrop {
		position: fixed;
		inset: 0;
		z-index: 999;
		background: transparent;
	}
</style>
