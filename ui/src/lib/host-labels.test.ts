import { describe, expect, it } from 'vitest';
import { labelProblem } from './host-labels.ts';

describe('labelProblem', () => {
	it.each(['web', 'env=prod', 'db-1=pg_16.2-a'])('accepts %s', (label) => {
		expect(labelProblem(label)).toBeNull();
	});

	it.each(['Web', '=prod', 'env=', 'env=..', 'env=Prod', 'a=b=c'])('refuses %s', (label) => {
		expect(labelProblem(label)).not.toBeNull();
	});
});
