/*
 * The rule of `validate_label` in the control plane: a tag or `key=value`. The control plane
 * decides; this check only shows the problem before the request.
 */
import { t } from '#lib/i18n/index.ts';

export const MAX_LABEL = 63;

export function labelProblem(label: string): string | null {
	return /^[a-z0-9-]+(=[a-z0-9][a-z0-9._-]*)?$/.test(label) ? null : t('hosts.labelInvalid');
}
