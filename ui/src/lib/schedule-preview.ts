import { service } from '#lib/api/index.ts';

// An undefined preview is pending. An empty list has no runs to show.
export type RunPreview = string[] | undefined;

export function previewRuns(
	cron: string,
	timeZone: string,
	count: number,
	update: (runs: RunPreview) => void
): (() => void) | void {
	if (!cron.trim() || !timeZone.trim()) {
		update([]);
		return;
	}
	update(undefined);
	let cancelled = false;
	const timer = setTimeout(async () => {
		try {
			const response = await service.previewSchedule({ cron, time_zone: timeZone, count });
			if (!cancelled) update(response.runs);
		} catch {
			if (!cancelled) update([]);
		}
	}, 200);
	return () => {
		cancelled = true;
		clearTimeout(timer);
	};
}
