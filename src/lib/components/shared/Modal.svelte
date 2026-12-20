<script lang="ts">
	import type { Snippet } from 'svelte';
	import { t } from '#lib/state/i18n.svelte.js';
	import { fadeAway, settleAway } from '#lib/motion.js';

	interface Props {
		open: boolean;
		onclose: () => void;
		title?: string;
		maxWidth?: string;
		/** A fixed height, for a dialog whose size must not follow its content —
		 *  Settings, where switching tabs would otherwise resize the window. */
		height?: string;
		/** False for a body that lays itself out edge to edge and scrolls its own
		 *  regions, instead of the default 20px padding and a single scroll. */
		padded?: boolean;
		/** Stacking order of the backdrop. Default 100; raise for dialogs that
		 *  must sit above other modals (e.g. host-key verification over Connect). */
		zIndex?: number;
		children: Snippet;
		actions?: Snippet;
	}

	let {
		open,
		onclose,
		title = '',
		maxWidth,
		height,
		padded = true,
		zIndex = 100,
		children,
		actions
	}: Props = $props();

	$effect(() => {
		if (!open) return;

		function onKeydown(e: KeyboardEvent) {
			if (e.key === 'Escape') {
				onclose();
			}
		}

		document.addEventListener('keydown', onKeydown);

		return () => {
			document.removeEventListener('keydown', onKeydown);
		};
	});

	/*
	 * 🔴 NO CLICK-OUTSIDE DISMISSAL, DELIBERATELY. It used to live here as
	 * `if (e.target === e.currentTarget) onclose()` on the backdrop, and it
	 * threw away people's work: a `click` fires on the nearest common ancestor
	 * of where the button went DOWN and where it came UP, so pressing inside a
	 * field, dragging a few pixels past the edge and releasing makes the
	 * backdrop that ancestor. The dialog closed and whatever had been typed was
	 * gone. Selecting text in an input near the edge is enough to do it.
	 *
	 * A dialog closes by its own buttons, or by Escape, which is a deliberate
	 * keystroke nobody presses by accident. Do not add a backdrop handler back.
	 */
</script>

{#if open}
	<div class="backdrop glass" style:z-index={zIndex} out:fadeAway|global>
		<div class="modal" out:settleAway|global role="dialog" aria-modal="true" aria-label={title || t('common.close_dialog')} style:max-width={maxWidth} style:height={height}>
			{#if title}
				<header class="modal-header">
					<h2 class="modal-title">{title}</h2>
					<button class="modal-close" onclick={onclose} aria-label={t('common.close_dialog')}>
						<svg width="14" height="14" viewBox="0 0 14 14" fill="none">
							<path d="M1 1L13 13M13 1L1 13" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
						</svg>
					</button>
				</header>
			{/if}

			<div class="modal-body" class:flush={!padded}>
				{@render children()}
			</div>

			{#if actions}
				<footer class="modal-actions">
					{@render actions()}
				</footer>
			{/if}
		</div>
	</div>
{/if}

<style>
	.backdrop {
		position: fixed;
		inset: 0;
		/* Clear of the phone's status and navigation bars (0 on a desktop). */
		padding: var(--safe-top) var(--safe-right) var(--safe-bottom) var(--safe-left);
		z-index: 100;
		display: flex;
		align-items: center;
		justify-content: center;
		animation: fadeIn var(--duration-default) var(--ease-enter);
	}

	.modal {
		background-color: var(--color-bg-elevated);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-modal);
		box-shadow: var(--shadow-elevated);
		/* Never wider than the window: a phone with a large display size is
		   narrower than 320px. */
		min-width: min(320px, calc(100vw - 16px));
		max-width: 520px;
		width: 90%;
		max-height: 85vh;
		display: flex;
		flex-direction: column;
		overflow: hidden;
		animation: scaleIn var(--duration-default) var(--ease-enter);
	}

	.modal-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 16px 20px;
		border-bottom: 1px solid var(--color-border);
	}

	.modal-title {
		font-size: 1rem;
		font-weight: 600;
		color: var(--color-text-primary);
		margin: 0;
	}

	.modal-close {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		border: none;
		border-radius: 6px;
		background: transparent;
		color: var(--color-text-secondary);
		cursor: pointer;
		transition: background-color var(--duration-default) var(--ease-default);
	}

	.modal-close:hover {
		background-color: var(--color-surface-active);
		color: var(--color-text-primary);
	}

	.modal-body {
		padding: 20px;
		overflow-y: auto;
		flex: 1;
		min-height: 0;
	}

	.modal-body.flush {
		padding: 0;
		overflow: hidden;
		display: flex;
		flex-direction: column;
	}

	.modal-actions {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 8px;
		padding: 16px 20px;
		border-top: 1px solid var(--color-border);
	}

	@keyframes fadeIn {
		from {
			opacity: 0;
		}
		to {
			opacity: 1;
		}
	}

	@keyframes scaleIn {
		from {
			opacity: 0;
			transform: scale(0.96);
		}
		to {
			opacity: 1;
			transform: scale(1);
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.backdrop,
		.modal {
			animation: none;
		}
	}
</style>
