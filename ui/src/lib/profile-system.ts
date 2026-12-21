/*
 * The systems of a profile: the operating systems that have paths in it (FR-PF-14). The profile
 * stores no system, so the editor, the lists and the host pickers derive it from the paths.
 */
import { t } from '#lib/i18n/index.ts';
import type { MessageKey } from '#lib/i18n/index.ts';

export type ProfileSystem = 'windows' | 'linux' | 'macos';
/** The choice of the editor: one system, several systems, or none before the first path. */
export type SystemChoice = ProfileSystem | 'several' | '';

export const SYSTEMS: readonly ProfileSystem[] = ['windows', 'linux', 'macos'];

type PathLists = Partial<Record<'all' | ProfileSystem, readonly string[]>>;

const NAMES: Record<SystemChoice, MessageKey> = {
	windows: 'profiles.pathsWindows',
	linux: 'profiles.pathsLinux',
	macos: 'profiles.pathsMacos',
	several: 'profiles.system.several',
	'': 'profiles.system.choose'
};

function hasPaths(list: readonly string[] | undefined): boolean {
	return (list ?? []).some((path) => path.trim() !== '');
}

export function isSystem(value: string): value is ProfileSystem {
	return (SYSTEMS as readonly string[]).includes(value);
}

/** A path in `all` applies on each system, so it gives all three. */
export function pathSystems(paths: PathLists | undefined): ProfileSystem[] {
	if (hasPaths(paths?.all)) return [...SYSTEMS];
	return SYSTEMS.filter((system) => hasPaths(paths?.[system]));
}

export function systemChoice(paths: PathLists | undefined): SystemChoice {
	const systems = pathSystems(paths);
	if (systems.length === 0) return '';
	return systems.length === 1 ? systems[0] : 'several';
}

export function systemName(choice: SystemChoice): string {
	return t(NAMES[choice]);
}

/** "Windows", "Windows, Linux" or "All systems"; empty for a profile without paths. */
export function systemsText(paths: PathLists | undefined): string {
	if (hasPaths(paths?.all)) return t('profiles.system.all');
	return pathSystems(paths).map(systemName).join(', ');
}

/** The same spellings as the control plane accepts for the OS of an agent. */
export function hostSystem(os: string): ProfileSystem | null {
	switch (os.trim().toLowerCase()) {
		case 'windows':
			return 'windows';
		case 'linux':
			return 'linux';
		case 'macos':
		case 'darwin':
		case 'mac':
			return 'macos';
		default:
			return null;
	}
}

/**
 * Why a host cannot run a profile of these systems, or null. A profile without paths and a host
 * that has not reported its OS yet are left to the server.
 */
export function hostSystemReason(
	host: { os: string },
	paths: PathLists | undefined
): string | null {
	const systems = pathSystems(paths);
	const system = hostSystem(host.os);
	if (systems.length === 0 || system === null || systems.includes(system)) return null;
	return t('profiles.system.hostReason', { systems: systemsText(paths) });
}
