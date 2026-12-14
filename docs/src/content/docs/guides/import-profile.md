---
title: Import a profile
description: Check a YAML file or the answer from an AI assistant and open the new profile in the editor.
---

An Operator or an Admin can import one new [profile](/restichub/concepts/profiles/) at a time. Only an Admin can import a profile with [server scripts](/restichub/guides/scripts/). You can use a file or paste text. An AI assistant is optional.

## Get a document

1. Open "Profiles" and select "Import".
2. If you have a document, go to [Check the profile](#check-the-profile).
3. In "Task", enter the operating systems and the paths to back up. Include the exclusions and retention rules you need.
4. Select "Show prompt". Check that the task contains no passwords, tokens or other private data.
5. Select "Copy prompt".
6. Paste the prompt into an AI assistant of your choice.

ResticHub adds the format rules and examples to the task. ResticHub sends nothing to the assistant.

## Check the profile

1. Paste the text into the "YAML" field or use "Select file". Use a UTF-8 file with the extension `.yaml` or `.yml`.
2. Select "Check". This step saves nothing and runs no script.
3. If the check fails, correct the field at the indicated position. You can use "Copy errors" to ask the same assistant for a correction.
4. After a change, select "Check" again.
5. Read the paths, exclusions, required parameters and retention rules. A retention rule can remove snapshots at the next repository maintenance.
6. Select "Open in editor".
7. Check the settings. To see the commands for a host, select "Restic commands".

   **Warning.** A script can run as root or LocalSystem. A format check cannot tell you if the code is safe. Check the complete code, the variables and the failure policy before you confirm the scripts.

8. Select "Save". For a profile with scripts, read the scripts, select the check box and select "Confirm and save".

The save creates a new profile. If the name exists, enter a different name. A [plan](/restichub/getting-started/profiles-and-plans/) selects the host, repository and schedule. A host needs the local trust mode and the interpreter to run a script.

## Example

```yaml
format: restichub/profile/v1
profile:
  name: 'Site uploads'
  parameters:
    - name: site
      kind: text
      required: true
  paths:
    linux: ['/srv/{{param.site}}/uploads']
  excludes: ['*.tmp']
```

Set [the parameter value](/restichub/guides/profile-parameters/) on the host or in the plan. With `site` set to `shop`, the path becomes `/srv/shop/uploads`. Without a value, you can import the profile. The plan needs a value before you save it.

## PostgreSQL example in the prompt

The script uses Bash and `pg_dump` on Linux. It connects to the local database `app` through the socket in `/var/run/postgresql`. The database role `backup` needs read access. Before you use the example, make sure that only root can write to `/var/backups/restichub`. Set the secret parameter `app_pg_password` on the host or in the plan.

The script replaces `app.dump` only after a successful dump. If the script fails, `abort_backup` stops the backup. Check that the file in `paths` agrees with the file that the script writes.

## Format and limits

- Use one document with the two keys `format` and `profile`. The control plane refuses unknown fields, duplicate keys, aliases and anchors.
- The [API](/restichub/reference/api/) accepts a JSON request with the string `yaml` at `POST /api/v1/profiles/import/validate`. The request limit is 3 MiB, including JSON escapes.
- The fields of `profile` are the fields of a new profile. Omit `retention` to keep all snapshots. A profile needs paths and options that work together on at least one operating system.
- For a script secret, declare a parameter of the kind `secret` without a default. In the script environment, use `kind: parameter` and give its name in `value`. An Admin selects the secret on the host or in the plan.
- Omit `hooks`, `template_id` and direct secret references of the kind `secret_ref`. The import does not accept a resticprofile configuration.
