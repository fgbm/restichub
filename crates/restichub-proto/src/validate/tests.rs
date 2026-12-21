use super::*;
use crate::agent::v1::{
    BackupStep, CheckStep, ForgetStep, LsStep, PruneStep, RestoreStep, SftpCredentials,
    SnapshotsStep, StatsStep, UnlockAllStep, UnlockStep,
};

const BAD_OPTION: &str = "--password-command=cmd /c calc";
const BAD_SHORT: &str = "-x";

fn repository() -> RepositoryAccess {
    RepositoryAccess {
        repository_id: "repo-1".to_owned(),
        location: "s3:s3.example.com/bucket".to_owned(),
        ..RepositoryAccess::default()
    }
}

fn job_with(steps: Vec<Step>) -> Job {
    Job {
        job_id: "job-1".to_owned(),
        tenant_id: "tenant-1".to_owned(),
        agent_id: "agent-1".to_owned(),
        repositories: vec![repository()],
        steps,
        ..Job::default()
    }
}

fn script(body: &str) -> ScriptStep {
    ScriptStep {
        name: string("dump"),
        interpreter: ScriptInterpreter::Bash as i32,
        phase: HookPhase::Before as i32,
        body: string(body),
        failure_policy: ScriptFailurePolicy::AbortBackup as i32,
        env: Vec::new(),
    }
}

fn script_job(script: ScriptStep) -> Job {
    job_with(vec![step(step::Kind::Script(script))])
}

#[test]
fn fr_hk_09_accepts_a_valid_script_and_rejects_every_broken_rule() {
    assert_eq!(validate_job(&script_job(script("echo ok\n"))), Ok(()));
    let invalid = |script: ScriptStep| {
        let job = script_job(script);
        assert_eq!(
            validate_job(&job),
            Err(reject(&job, RejectReason::InvalidScript))
        );
    };
    invalid(script("  \n"));
    invalid(script(&"x".repeat(MAX_SCRIPT_BODY_BYTES + 1)));
    invalid(script("echo\0"));
    invalid(ScriptStep {
        name: String::new(),
        ..script("echo")
    });
    invalid(ScriptStep {
        name: "a\nb".to_owned(),
        ..script("echo")
    });
    invalid(ScriptStep {
        interpreter: 0,
        ..script("echo")
    });
    invalid(ScriptStep {
        phase: 0,
        ..script("echo")
    });
    invalid(ScriptStep {
        failure_policy: 0,
        ..script("echo")
    });
    let variable = |name: &str, value: Option<script_env::Value>| ScriptStep {
        env: vec![crate::agent::v1::ScriptEnv {
            name: name.to_owned(),
            value,
        }],
        ..script("echo")
    };
    let plain = || Some(script_env::Value::StringValue(string("x")));
    for name in ["", "1A", "A-B", "PATH", "path", "LD_PRELOAD", "BASH_ENV"] {
        invalid(variable(name, plain()));
    }
    invalid(variable("PGHOST", None));
    invalid(variable(
        "PGHOST",
        Some(script_env::Value::StringValue(string("a\nb"))),
    ));
    let mut twice = variable("PGHOST", plain());
    twice.env.push(twice.env[0].clone());
    invalid(twice);
    let accepted = variable(
        "PGPASSWORD",
        Some(script_env::Value::SecretValue(string("line1\nline2"))),
    );
    assert_eq!(validate_job(&script_job(accepted)), Ok(()));
}

fn job_with_sftp(credentials: SftpCredentials) -> Job {
    let mut job = job_with(vec![step(step::Kind::Unlock(UnlockStep {
        repository_id: string("repo-1"),
    }))]);
    job.repositories[0].backend_credentials = Some(BackendCredentials::Sftp(credentials));
    job
}

fn step(kind: step::Kind) -> Step {
    Step {
        step_id: "step-1".to_owned(),
        kind: Some(kind),
        ..Step::default()
    }
}

fn string(value: &str) -> String {
    value.to_owned()
}

fn tagged() -> SnapshotsFilter {
    SnapshotsFilter {
        tags: vec![string("restichub-profile-a")],
        ..SnapshotsFilter::default()
    }
}

fn malformed(job: &Job) -> bool {
    validate_job(job) == Err(reject(job, RejectReason::Malformed))
}

#[test]
fn ac_pr_08_accepts_valid_job() {
    let steps = vec![
        step(step::Kind::Backup(BackupStep {
            repository_id: string("repo-1"),
            paths: vec![string("/srv"), string("/etc")],
            excludes: vec![string("*.tmp")],
            tags: vec![string("daily")],
            ..BackupStep::default()
        })),
        step(step::Kind::Check(CheckStep {
            repository_id: string("repo-1"),
            read_data_subset: string("10%"),
            ..CheckStep::default()
        })),
        step(step::Kind::Snapshots(SnapshotsStep {
            repository_id: string("repo-1"),
            ..SnapshotsStep::default()
        })),
        step(step::Kind::Ls(LsStep {
            repository_id: string("repo-1"),
            snapshot_id: string("0123abcd"),
            path: string("/srv"),
            ..LsStep::default()
        })),
        step(step::Kind::Restore(RestoreStep {
            repository_id: string("repo-1"),
            snapshot_id: string("0123abcd"),
            target: string("/restore"),
            overwrite: OverwriteMode::Never as i32,
            ..RestoreStep::default()
        })),
        step(step::Kind::Unlock(UnlockStep {
            repository_id: string("repo-1"),
        })),
        step(step::Kind::Forget(ForgetStep {
            repository_id: string("repo-1"),
            filter: Some(tagged()),
            keep_within: string("30d"),
            ..ForgetStep::default()
        })),
        step(step::Kind::Prune(PruneStep {
            repository_id: string("repo-1"),
            max_unused: string("5%"),
            max_repack_size: string("50M"),
            ..PruneStep::default()
        })),
        step(step::Kind::Stats(StatsStep {
            repository_id: string("repo-1"),
            snapshot_ids: vec![string("0123abcd")],
            ..StatsStep::default()
        })),
    ];

    assert_eq!(validate_job(&job_with(steps)), Ok(()));
}

#[test]
fn fr_rp_08_rejects_a_forget_without_a_tag_filter() {
    let filters = [
        None,
        Some(SnapshotsFilter::default()),
        Some(SnapshotsFilter {
            hosts: vec![string("host-a")],
            paths: vec![string("/srv")],
            ..SnapshotsFilter::default()
        }),
    ];
    for filter in filters {
        let job = job_with(vec![step(step::Kind::Forget(ForgetStep {
            repository_id: string("repo-1"),
            filter,
            ..ForgetStep::default()
        }))]);
        assert!(malformed(&job), "{:?}", job.steps);
    }
    for filter in [
        tagged(),
        SnapshotsFilter {
            all_tags: vec![string("restichub-profile-a"), string("daily")],
            ..SnapshotsFilter::default()
        },
    ] {
        let job = job_with(vec![step(step::Kind::Forget(ForgetStep {
            repository_id: string("repo-1"),
            filter: Some(filter),
            ..ForgetStep::default()
        }))]);
        assert_eq!(validate_job(&job), Ok(()));
    }
}

#[test]
fn fr_sc_06_unlock_all_runs_only_alone() {
    let unlock_all = || {
        step(step::Kind::UnlockAll(UnlockAllStep {
            repository_id: string("repo-1"),
        }))
    };
    let unlock = step(step::Kind::Unlock(UnlockStep {
        repository_id: string("repo-1"),
    }));
    assert_eq!(validate_job(&job_with(vec![unlock_all()])), Ok(()));
    assert!(malformed(&job_with(vec![unlock.clone(), unlock_all()])));
    assert!(malformed(&job_with(vec![unlock_all(), unlock])));
    assert!(malformed(&job_with(vec![unlock_all(), unlock_all()])));
}

#[test]
fn ac_pr_08_rejects_flag_like_value_in_format_fields() {
    let jobs = vec![
        job_with(vec![step(step::Kind::Check(CheckStep {
            repository_id: string("repo-1"),
            read_data_subset: string(BAD_OPTION),
            ..CheckStep::default()
        }))]),
        job_with(vec![step(step::Kind::Ls(LsStep {
            repository_id: string("repo-1"),
            snapshot_id: string(BAD_OPTION),
            ..LsStep::default()
        }))]),
        job_with(vec![step(step::Kind::Forget(ForgetStep {
            repository_id: string("repo-1"),
            filter: Some(tagged()),
            keep_within: string(BAD_OPTION),
            ..ForgetStep::default()
        }))]),
        job_with(vec![step(step::Kind::Prune(PruneStep {
            repository_id: string("repo-1"),
            max_unused: string(BAD_OPTION),
            ..PruneStep::default()
        }))]),
        job_with(vec![step(step::Kind::Prune(PruneStep {
            repository_id: string("repo-1"),
            max_repack_size: string(BAD_OPTION),
            ..PruneStep::default()
        }))]),
    ];

    for job in &jobs {
        assert!(malformed(job), "{:?}", job.steps);
    }
}

#[test]
fn ac_pr_08_rejects_short_flag_in_format_fields() {
    let jobs = vec![
        job_with(vec![step(step::Kind::Check(CheckStep {
            repository_id: string("repo-1"),
            read_data_subset: string(BAD_SHORT),
            ..CheckStep::default()
        }))]),
        job_with(vec![step(step::Kind::Ls(LsStep {
            repository_id: string("repo-1"),
            snapshot_id: string(BAD_SHORT),
            ..LsStep::default()
        }))]),
        job_with(vec![step(step::Kind::Forget(ForgetStep {
            repository_id: string("repo-1"),
            filter: Some(tagged()),
            keep_within: string(BAD_SHORT),
            ..ForgetStep::default()
        }))]),
        job_with(vec![step(step::Kind::Prune(PruneStep {
            repository_id: string("repo-1"),
            max_unused: string(BAD_SHORT),
            ..PruneStep::default()
        }))]),
    ];

    for job in &jobs {
        assert!(malformed(job), "{:?}", job.steps);
    }
}

#[test]
fn ac_pr_08_allows_flag_like_value_in_free_fields() {
    let steps = vec![
        step(step::Kind::Backup(BackupStep {
            repository_id: string("repo-1"),
            paths: vec![string(BAD_OPTION), string(BAD_SHORT)],
            excludes: vec![string(BAD_OPTION)],
            tags: vec![string(BAD_SHORT)],
            ..BackupStep::default()
        })),
        step(step::Kind::Ls(LsStep {
            repository_id: string("repo-1"),
            snapshot_id: string("0123abcd"),
            path: string(BAD_OPTION),
            ..LsStep::default()
        })),
    ];

    assert_eq!(validate_job(&job_with(steps)), Ok(()));
}

#[test]
fn ac_pr_08_rejects_newline_in_any_field() {
    let newline = "value\nwith-newline";
    let jobs = vec![
        job_with(vec![step(step::Kind::Backup(BackupStep {
            repository_id: string("repo-1"),
            paths: vec![string(newline)],
            ..BackupStep::default()
        }))]),
        job_with(vec![step(step::Kind::Backup(BackupStep {
            repository_id: string("repo-1"),
            paths: vec![string("/srv")],
            excludes: vec![string(newline)],
            ..BackupStep::default()
        }))]),
        job_with(vec![step(step::Kind::Backup(BackupStep {
            repository_id: string("repo-1"),
            paths: vec![string("/srv")],
            tags: vec![string(newline)],
            ..BackupStep::default()
        }))]),
        job_with(vec![step(step::Kind::Ls(LsStep {
            repository_id: string("repo-1"),
            snapshot_id: string("0123abcd"),
            path: string(newline),
            ..LsStep::default()
        }))]),
    ];

    for job in &jobs {
        assert!(malformed(job), "{:?}", job.steps);
    }

    let mut with_newline_repository = job_with(vec![step(step::Kind::Unlock(UnlockStep {
        repository_id: string("repo-1"),
    }))]);
    with_newline_repository.repositories[0].location = string(newline);
    assert!(malformed(&with_newline_repository));

    let with_newline_known_hosts = job_with_sftp(SftpCredentials {
        known_hosts_entry: string(newline),
        ..SftpCredentials::default()
    });
    assert!(malformed(&with_newline_known_hosts));
}

#[test]
fn ac_pr_08_allows_line_breaks_in_sftp_private_key() {
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\nBBBB\r\n\
               -----END OPENSSH PRIVATE KEY-----";
    let job = job_with_sftp(SftpCredentials {
        private_key: string(key),
        ..SftpCredentials::default()
    });

    assert_eq!(validate_job(&job), Ok(()));
}

#[test]
fn ac_pr_08_rejects_nul_in_sftp_private_key() {
    let job = job_with_sftp(SftpCredentials {
        private_key: string("key\0value"),
        ..SftpCredentials::default()
    });

    assert!(malformed(&job));
}

#[test]
fn ac_pr_08_accepts_empty_optional_strings() {
    let steps = vec![
        step(step::Kind::Check(CheckStep {
            repository_id: string("repo-1"),
            read_data_subset: String::new(),
            ..CheckStep::default()
        })),
        step(step::Kind::Forget(ForgetStep {
            repository_id: string("repo-1"),
            filter: Some(tagged()),
            keep_within: String::new(),
            ..ForgetStep::default()
        })),
    ];

    assert_eq!(validate_job(&job_with(steps)), Ok(()));
}

#[test]
fn ac_pr_08_rejects_unknown_step_kind() {
    let unknown = Step {
        step_id: string("step-1"),
        ..Step::default()
    };
    let job = job_with(vec![unknown]);

    assert_eq!(
        validate_job(&job),
        Err(reject(&job, RejectReason::UnsupportedStep))
    );
}

#[test]
fn ac_pr_08_rejects_unknown_repository() {
    let job = job_with(vec![step(step::Kind::Backup(BackupStep {
        repository_id: string("repo-9"),
        paths: vec![string("/srv")],
        ..BackupStep::default()
    }))]);

    assert!(malformed(&job));
}

#[test]
fn ac_pr_08_rejects_missing_required_fields() {
    let jobs = vec![
        job_with(Vec::new()),
        job_with(vec![step(step::Kind::Backup(BackupStep {
            paths: vec![string("/srv")],
            ..BackupStep::default()
        }))]),
        job_with(vec![step(step::Kind::Backup(BackupStep {
            repository_id: string("repo-1"),
            ..BackupStep::default()
        }))]),
        job_with(vec![step(step::Kind::Ls(LsStep {
            repository_id: string("repo-1"),
            ..LsStep::default()
        }))]),
        job_with(vec![step(step::Kind::Restore(RestoreStep {
            repository_id: string("repo-1"),
            target: string("/restore"),
            ..RestoreStep::default()
        }))]),
        job_with(vec![step(step::Kind::Restore(RestoreStep {
            repository_id: string("repo-1"),
            snapshot_id: string("latest"),
            ..RestoreStep::default()
        }))]),
    ];

    for job in &jobs {
        assert!(malformed(job), "{:?}", job.steps);
    }
}

#[test]
fn ac_pr_08_rejects_empty_or_comma_tag() {
    let bad_tags = ["", ",", "a,b", " daily", "daily ", "a\tb"];
    for bad in bad_tags {
        let jobs = [
            job_with(vec![step(step::Kind::Backup(BackupStep {
                repository_id: string("repo-1"),
                paths: vec![string("/srv")],
                tags: vec![string(bad)],
                ..BackupStep::default()
            }))]),
            job_with(vec![step(step::Kind::Snapshots(SnapshotsStep {
                repository_id: string("repo-1"),
                tags: vec![string(bad)],
                ..SnapshotsStep::default()
            }))]),
            job_with(vec![step(step::Kind::Forget(ForgetStep {
                repository_id: string("repo-1"),
                filter: Some(tagged()),
                keep_tags: vec![string(bad)],
                ..ForgetStep::default()
            }))]),
            job_with(vec![step(step::Kind::Forget(ForgetStep {
                repository_id: string("repo-1"),
                filter: Some(SnapshotsFilter {
                    tags: vec![string(bad)],
                    ..SnapshotsFilter::default()
                }),
                ..ForgetStep::default()
            }))]),
            job_with(vec![step(step::Kind::Forget(ForgetStep {
                repository_id: string("repo-1"),
                filter: Some(SnapshotsFilter {
                    all_tags: vec![string(bad)],
                    ..SnapshotsFilter::default()
                }),
                ..ForgetStep::default()
            }))]),
        ];
        for job in &jobs {
            assert!(malformed(job), "{bad:?}");
        }
    }
}

#[test]
fn ac_pr_08_accepts_a_plain_tag() {
    let job = job_with(vec![step(step::Kind::Backup(BackupStep {
        repository_id: string("repo-1"),
        paths: vec![string("/srv")],
        tags: vec![string("daily"), string("-x"), string("env=prod")],
        ..BackupStep::default()
    }))]);
    assert_eq!(validate_job(&job), Ok(()));
}

#[test]
fn ac_pr_08_rejects_program_running_location() {
    let bad = [
        "rclone:remote:path",
        "sftp:host:/srv",
        "-x",
        "-o",
        "local:/srv/repo",
        "b2:bucket:path",
        "azure:container:/",
        "gs:bucket:/",
        "ftp://host/repo",
        "s3:ftp://host/bucket",
        "rest:ftp://host/",
        "relative/path",
        "C:relative",
    ];
    for location in bad {
        let mut job = job_with(vec![step(step::Kind::Unlock(UnlockStep {
            repository_id: string("repo-1"),
        }))]);
        job.repositories[0].location = string(location);
        assert!(malformed(&job), "{location}");
    }
}

#[test]
fn ac_pr_08_accepts_a_native_location() {
    let good = [
        "s3:s3.example.com/bucket",
        "s3:https://minio.example.com/bucket",
        "s3:http://minio.local:9000/bucket",
        "rest:https://rest.example.com/",
        "rest:http://rest.local:8000/",
        "/srv/backup",
        "C:\\backup",
        "c:/backup",
    ];
    for location in good {
        let mut job = job_with(vec![step(step::Kind::Unlock(UnlockStep {
            repository_id: string("repo-1"),
        }))]);
        job.repositories[0].location = string(location);
        assert_eq!(validate_job(&job), Ok(()), "{location}");
    }
}

#[test]
fn ac_pr_08_rejects_format_and_separator_characters() {
    let bad = [
        "value\u{202E}", // right-to-left override (Cf)
        "value\u{200B}", // zero width space (Cf)
        "value\u{2028}", // line separator (Zl)
        "value\u{2029}", // paragraph separator (Zp)
        "value\u{001B}", // ESC (Cc)
        "value\u{007F}", // DEL (Cc)
        "value\u{FEFF}", // byte order mark (Cf)
    ];
    for value in bad {
        let job = job_with(vec![step(step::Kind::Backup(BackupStep {
            repository_id: string("repo-1"),
            paths: vec![string(value)],
            ..BackupStep::default()
        }))]);
        assert!(malformed(&job), "{value:?}");
    }
}
#[test]
fn ac_rs_03_rejects_a_restore_or_ls_step_outside_its_contract() {
    let restore = |change: fn(&mut RestoreStep)| {
        let mut restore = RestoreStep {
            repository_id: string("repo-1"),
            snapshot_id: string("0123abcd"),
            target: string("/restore"),
            overwrite: OverwriteMode::Never as i32,
            ..RestoreStep::default()
        };
        change(&mut restore);
        job_with(vec![step(step::Kind::Restore(restore))])
    };
    assert_eq!(validate_job(&restore(|_| {})), Ok(()));
    assert!(malformed(&restore(|r| r.target = string("restore"))));
    assert!(malformed(&restore(|r| r.target = string("../restore"))));
    assert!(malformed(&restore(|r| r.includes = vec![string("")])));
    assert!(malformed(&restore(|r| r.excludes = vec![string("")])));
    assert!(malformed(&restore(|r| r.overwrite = 99)));
    assert!(malformed(&restore(|r| {
        r.overwrite = OverwriteMode::Unspecified as i32;
    })));
    assert!(malformed(&restore(|r| r.snapshot_id = string("latest"))));
    assert!(malformed(&restore(|r| {
        r.dry_run = true;
        r.verify = true;
    })));
    assert_eq!(
        validate_job(&restore(|r| r.dry_run = true)),
        Ok(()),
        "a dry run alone is valid"
    );
    assert!(malformed(&restore(|r| r.target = string("/srv/../etc"))));
    assert!(malformed(&restore(
        |r| r.target = string("C:\\srv\\..\\etc")
    )));
    assert!(malformed(&restore(|r| {
        r.includes = vec![string("/srv")];
        r.excludes = vec![string("*.log")];
    })));
    assert_eq!(
        validate_job(&restore(|r| r.target = string("C:\\restore"))),
        Ok(())
    );
    let ls = |path: &str, limit: u64| {
        job_with(vec![step(step::Kind::Ls(LsStep {
            repository_id: string("repo-1"),
            snapshot_id: string("0123abcd"),
            path: string(path),
            limit,
            ..LsStep::default()
        }))])
    };
    assert_eq!(validate_job(&ls("", 0)), Ok(()));
    let latest = job_with(vec![step(step::Kind::Ls(LsStep {
        repository_id: string("repo-1"),
        snapshot_id: string("latest"),
        ..LsStep::default()
    }))]);
    assert!(malformed(&latest), "a listing names one snapshot");
    assert_eq!(validate_job(&ls("/C/Users", MAX_LS_LIMIT)), Ok(()));
    assert!(malformed(&ls("/etc", MAX_LS_LIMIT + 1)));
}
