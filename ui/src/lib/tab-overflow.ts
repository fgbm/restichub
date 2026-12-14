export interface TabRow {
	/** Width of each tab in px, in the order of the row. */
	widths: number[];
	/** Width that the row gives to its tabs. */
	room: number;
	moreWidth: number;
	gap: number;
	/** Index of the current tab, or -1. */
	current: number;
}

/**
 * Which tabs stay in the row; the others go to the "More" menu. The current tab always stays,
 * and the row keeps a leading run of the other tabs so that their order does not change.
 */
export function fitTabs({ widths, room, moreWidth, gap, current }: TabRow): boolean[] {
	const total = widths.reduce((sum, width) => sum + width, 0) + gap * (widths.length - 1);
	if (total <= room) return widths.map(() => true);

	const shown = widths.map((_, index) => index === current);
	let left = room - moreWidth - (current >= 0 ? widths[current] + gap : 0);
	for (const [index, width] of widths.entries()) {
		if (index === current) continue;
		if (width + gap > left) break;
		left -= width + gap;
		shown[index] = true;
	}
	return shown;
}
