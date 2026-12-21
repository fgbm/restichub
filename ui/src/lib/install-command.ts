/*
 * The commands that a person runs on a host (FR-IN-10, ADR-0057). The scripts and the packages
 * come from the control plane, so the host needs no other server.
 */
import type { ResticSource } from '#lib/api/index.ts';

export type HostOs = 'linux' | 'windows';

export interface InstallOptions {
	/** The address of the control plane. */
	origin: string;
	/** An enrollment token. Without a token the command upgrades the agent. */
	token?: string;
	/** A new registration of a host that already has an identity. */
	force?: boolean;
	resticSource: ResticSource;
}

export interface AgentPackage {
	arch: string;
	path: string;
}

export const agentPackages: Record<HostOs, AgentPackage[]> = {
	linux: [
		{ arch: 'x86_64', path: '/download/restichub-agent-linux-amd64.tar.gz' },
		{ arch: 'arm64', path: '/download/restichub-agent-linux-arm64.tar.gz' }
	],
	windows: [{ arch: 'x86_64', path: '/download/restichub-agent-windows-amd64.zip' }]
};

export function hostOs(os: string): HostOs {
	return os.toLowerCase().startsWith('windows') ? 'windows' : 'linux';
}

function agentOptions({ origin, token, force, resticSource }: InstallOptions): string {
	return [
		`--url ${origin}`,
		token && `--token ${token}`,
		force && '--force',
		`--restic-source ${resticSource === 'control_plane' ? 'control-plane' : 'github'}`
	]
		.filter(Boolean)
		.join(' ');
}

export function installCommand(os: HostOs, options: InstallOptions): string {
	const script = `${options.origin}/download/agent-install`;
	return os === 'linux'
		? `curl -fsSL ${script}.sh | sudo sh -s -- ${agentOptions(options)}`
		: `[Net.ServicePointManager]::SecurityProtocol = 'Tls12'; & ([scriptblock]::Create((iwr -UseBasicParsing ${script}.ps1).Content)) ${agentOptions(options)}`;
}

/** The command for the directory of an agent package that a person unpacked. */
export function registerCommand(os: HostOs, options: InstallOptions): string {
	const agent = os === 'linux' ? 'sudo ./restichub-agent' : '.\\restichub-agent.exe';
	return `${agent} register ${agentOptions(options)}`;
}
