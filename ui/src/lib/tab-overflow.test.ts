import { describe, expect, it } from 'vitest';
import { fitTabs } from './tab-overflow.ts';

const widths = [80, 80, 120, 100, 140];

describe('fitTabs', () => {
	it('keeps_all_tabs_when_the_row_has_room', () => {
		expect(fitTabs({ widths, room: 536, moreWidth: 70, gap: 4, current: 4 })).toEqual([
			true,
			true,
			true,
			true,
			true
		]);
	});

	it('moves_the_tabs_after_the_first_that_does_not_fit_to_the_menu', () => {
		// 300 - 70 (more) - 4 = 226: 80 + 4, 80 + 4 fit, 120 + 4 does not.
		expect(fitTabs({ widths, room: 300, moreWidth: 70, gap: 4, current: -1 })).toEqual([
			true,
			true,
			false,
			false,
			false
		]);
	});

	it('keeps_the_current_tab_when_it_is_at_the_end', () => {
		// 300 - 70 - 4 - (140 + 4) = 82: only the first tab fits next to the current one.
		expect(fitTabs({ widths, room: 300, moreWidth: 70, gap: 4, current: 4 })).toEqual([
			true,
			false,
			false,
			false,
			true
		]);
	});

	it('keeps_the_current_tab_when_nothing_else_fits', () => {
		expect(fitTabs({ widths, room: 150, moreWidth: 70, gap: 4, current: 2 })).toEqual([
			false,
			false,
			true,
			false,
			false
		]);
	});
});
