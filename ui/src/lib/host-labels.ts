/*
 * The rule of `validate_label` in the control plane: 1 to 63 characters from a-z, 0-9 and the
 * hyphen. The control plane decides; this check only shows the problem before the request.
 */
import { t } from '#lib/i18n/index.ts';

export const MAX_LABEL = 63;

export function labelProblem(label: string): string | null {
	return /^[a-z0-9-]+$/.test(label) ? null : t('hosts.labelInvalid');
}
