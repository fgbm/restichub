import { render, screen } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import CommandField from './CommandField.svelte';

describe('CommandField', () => {
	it('shows the full command and copies it', async () => {
		const user = userEvent.setup();
		const value = 'curl -fsSL https://backup.example.com/x.sh | sudo sh -s -- --token re_x';
		render(CommandField, { value });

		expect(screen.getByRole('code')).toHaveTextContent(value);
		await user.click(screen.getByRole('button', { name: 'Copy' }));
		expect(await navigator.clipboard.readText()).toBe(value);
		expect(screen.getByRole('button', { name: 'Copied' })).toBeInTheDocument();
	});
});
