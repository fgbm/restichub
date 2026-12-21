//! Converts a profile to typed steps (FR-PF-04, FR-PF-05).
//!
//! A parameter expands in the paths, the excludes, the exclude files, the tags and the script
//! variables, and never in the retention or the check fields (FR-PF-10, ADR-0047).

use restichub_proto::agent::v1::{
    BackupStep, CheckStep, ForgetGroupBy, ForgetStep, Job, ProcessPriority, PruneStep,
    RepositoryAccess, SnapshotsFilter, Step, step,
};

use crate::error::{CompileError, FieldPath};
use crate::option::ResticOption;
use crate::profile::{CheckOptions, GroupBy, HookPhase, JobLimits, Priority, Profile, Retention};
use crate::target::{OperatingSystem, ResticVersion, TargetFacts};
use crate::template::{self, TemplateError};

/// The prefix of the tags that only the control plane sets (FR-RP-08).
const RESERVED_TAG_PREFIX: &str = "restichub-";

/// The repository identifier of the compile contract when the caller has none (ADR-0047).
///
/// A profile does not name a repository, so the save-time check and the preview of a profile
/// without a plan still build the steps. The value never reaches an agent.
pub(crate) const UNBOUND_REPOSITORY_ID: &str = "unbound";

/// The steps of one target agent, in execution order (FR-PF-04).
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub steps: Vec<PlannedStep>,
    pub limits: JobLimits,
}

/// One step and whether only the maintenance agent runs it (FR-RP-08).
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedStep {
    pub step: Step,
    /// True for `forget`, `prune` and `check` (FR-RP-08).
    pub maintenance: bool,
}

/// Converts a profile to a plan for one target agent and one repository (FR-PF-04, ADR-0047).
///
/// The step order is the `before` scripts, the `backup` step, the remaining
/// scripts, then the maintenance steps `forget`, `prune` and `check`. A `None` repository gives
/// the steps of a placeholder repository identifier.
///
/// # Errors
///
/// Returns a [`CompileError`] for an unsupported restic version, an option
/// that the operating system or the restic version does not allow, an invalid value or a
/// template that does not expand.
pub fn compile(
    profile: &Profile,
    repository_id: Option<&str>,
    target: &TargetFacts,
) -> Result<Plan, CompileError> {
    if target.restic_version < ResticVersion::MIN_SUPPORTED {
        return Err(CompileError::UnsupportedRestic {
            installed: target.restic_version,
            required: ResticVersion::MIN_SUPPORTED,
        });
    }
    validate_platform(profile, target)?;
    validate_scripts(profile, target)?;

    let repository_id = repository_id.unwrap_or(UNBOUND_REPOSITORY_ID);
    let steps = build_steps(profile, repository_id, target)?;
    check_contract(&steps, repository_id)?;

    Ok(Plan {
        steps,
        limits: profile.limits,
    })
}

fn validate_platform(profile: &Profile, target: &TargetFacts) -> Result<(), CompileError> {
    if profile.options.use_fs_snapshot && target.os != OperatingSystem::Windows {
        return Err(CompileError::UnsupportedOs {
            field: FieldPath::new("options.use_fs_snapshot"),
            option: ResticOption::UseFsSnapshot,
            os: target.os,
        });
    }

    for (option, field) in emitted_options(profile) {
        let required = option.minimum_version();
        if target.restic_version < required {
            return Err(CompileError::IncompatibleOption {
                field,
                option,
                required,
                installed: target.restic_version,
            });
        }
    }

    Ok(())
}

fn emitted_options(profile: &Profile) -> Vec<(ResticOption, FieldPath)> {
    let mut options = Vec::new();
    let backup = &profile.options;
    let flags = [
        (backup.use_fs_snapshot, ResticOption::UseFsSnapshot),
        (backup.one_file_system, ResticOption::OneFileSystem),
        (backup.exclude_caches, ResticOption::ExcludeCaches),
        (backup.limit_upload_kib > 0, ResticOption::LimitUpload),
        (backup.limit_download_kib > 0, ResticOption::LimitDownload),
    ];
    for (present, option) in flags {
        if present {
            options.push((
                option,
                FieldPath::new(format!("options.{}", option_name(option))),
            ));
        }
    }
    // The control plane always sends --retry-lock (FR-SC-05).
    options.push((ResticOption::RetryLock, FieldPath::new("options")));

    if let Some(retention) = &profile.retention {
        let counts = [
            (retention.keep_last, ResticOption::KeepLast, "keep_last"),
            (
                retention.keep_hourly,
                ResticOption::KeepHourly,
                "keep_hourly",
            ),
            (retention.keep_daily, ResticOption::KeepDaily, "keep_daily"),
            (
                retention.keep_weekly,
                ResticOption::KeepWeekly,
                "keep_weekly",
            ),
            (
                retention.keep_monthly,
                ResticOption::KeepMonthly,
                "keep_monthly",
            ),
            (
                retention.keep_yearly,
                ResticOption::KeepYearly,
                "keep_yearly",
            ),
        ];
        for (count, option, name) in counts {
            if count > 0 {
                options.push((option, FieldPath::new(format!("retention.{name}"))));
            }
        }
        if !retention.keep_within.is_empty() {
            options.push((
                ResticOption::KeepWithin,
                FieldPath::new("retention.keep_within"),
            ));
        }
        if !retention.keep_tags.is_empty() {
            options.push((
                ResticOption::KeepTags,
                FieldPath::new("retention.keep_tags"),
            ));
        }
    }

    if let Some(check) = &profile.check
        && !check.read_data_subset.is_empty()
    {
        options.push((
            ResticOption::ReadDataSubset,
            FieldPath::new("check.read_data_subset"),
        ));
    }

    options
}

fn option_name(option: ResticOption) -> &'static str {
    match option {
        ResticOption::UseFsSnapshot => "use_fs_snapshot",
        ResticOption::OneFileSystem => "one_file_system",
        ResticOption::ExcludeCaches => "exclude_caches",
        ResticOption::LimitUpload => "limit_upload_kib",
        ResticOption::LimitDownload => "limit_download_kib",
        _ => "option",
    }
}

fn validate_scripts(profile: &Profile, target: &TargetFacts) -> Result<(), CompileError> {
    for (index, script) in profile.scripts.iter().enumerate() {
        crate::script::check_script(index, script, target)?;
    }
    Ok(())
}

fn build_steps(
    profile: &Profile,
    repository_id: &str,
    target: &TargetFacts,
) -> Result<Vec<PlannedStep>, CompileError> {
    let mut steps = Vec::new();

    push_scripts(&mut steps, profile, HookPhase::Before, target)?;

    steps.push(PlannedStep {
        step: backup_step(profile, repository_id, target)?,
        maintenance: false,
    });

    // The agent derives the order from the phase, not from the position (FR-HK-05). The listed
    // order is the order of a run, so the preview reads like the job.
    for phase in [
        HookPhase::After,
        HookPhase::OnSuccess,
        HookPhase::OnError,
        HookPhase::Finally,
    ] {
        push_scripts(&mut steps, profile, phase, target)?;
    }

    if let Some(retention) = &profile.retention {
        steps.push(PlannedStep {
            step: forget_step(profile, repository_id, retention, target)?,
            maintenance: true,
        });
        steps.push(PlannedStep {
            step: prune_step(repository_id, profile.options.priority),
            maintenance: true,
        });
    }

    if let Some(check) = &profile.check {
        steps.push(PlannedStep {
            step: check_step(repository_id, check, profile.options.priority, target)?,
            maintenance: true,
        });
    }

    Ok(steps)
}

/// Adds the scripts of one phase, in the order of the profile (FR-HK-09).
fn push_scripts(
    steps: &mut Vec<PlannedStep>,
    profile: &Profile,
    phase: HookPhase,
    target: &TargetFacts,
) -> Result<(), CompileError> {
    for (index, script) in profile.scripts.iter().enumerate() {
        if script.phase == phase {
            steps.push(PlannedStep {
                step: crate::script::script_step(index, script, target)?,
                maintenance: false,
            });
        }
    }
    Ok(())
}

fn backup_step(
    profile: &Profile,
    repository_id: &str,
    target: &TargetFacts,
) -> Result<Step, CompileError> {
    let mut paths = Vec::new();
    for (index, path) in profile.paths.all.iter().enumerate() {
        paths.push(expand_path(path, target, &format!("paths.all[{index}]"))?);
    }
    if let Some(extra) = profile.paths.by_os.get(&target.os) {
        for (index, path) in extra.iter().enumerate() {
            paths.push(expand_path(path, target, &format!("paths.by_os[{index}]"))?);
        }
    }
    if paths.is_empty() {
        return Err(CompileError::NoPaths { os: target.os });
    }

    let mut excludes = Vec::new();
    for (index, exclude) in profile.excludes.iter().enumerate() {
        excludes.push(expand_field(
            exclude,
            target,
            &format!("excludes[{index}]"),
        )?);
    }
    let mut exclude_files = Vec::new();
    for (index, file) in profile.exclude_files.iter().enumerate() {
        exclude_files.push(expand_field(
            file,
            target,
            &format!("exclude_files[{index}]"),
        )?);
    }
    let mut tags = Vec::new();
    for (index, tag) in profile.tags.iter().enumerate() {
        tags.push(expand_tag(tag, target, &format!("tags[{index}]"))?);
    }
    tags.extend(profile.profile_tag.iter().cloned());

    let options = &profile.options;
    Ok(Step {
        step_id: "backup".to_owned(),
        timeout_seconds: 0,
        kind: Some(step::Kind::Backup(BackupStep {
            repository_id: repository_id.to_owned(),
            paths,
            excludes,
            exclude_files,
            tags,
            use_fs_snapshot: options.use_fs_snapshot,
            one_file_system: options.one_file_system,
            exclude_caches: options.exclude_caches,
            limit_upload_kib: options.limit_upload_kib,
            limit_download_kib: options.limit_download_kib,
            retry_lock: true,
            priority: process_priority(options.priority) as i32,
        })),
    })
}

fn process_priority(priority: Priority) -> ProcessPriority {
    match priority {
        Priority::Normal => ProcessPriority::Unspecified,
        Priority::Low => ProcessPriority::Low,
    }
}

fn forget_step(
    profile: &Profile,
    repository_id: &str,
    retention: &Retention,
    target: &TargetFacts,
) -> Result<Step, CompileError> {
    let keep_within =
        expand_maintenance_field(&retention.keep_within, target, "retention.keep_within")?;

    let mut keep_tags = Vec::new();
    for (index, tag) in retention.keep_tags.iter().enumerate() {
        keep_tags.push(expand_maintenance_tag(
            tag,
            target,
            &format!("retention.keep_tags[{index}]"),
        )?);
    }

    let mut filter = SnapshotsFilter::default();
    for (index, host) in retention.filter.hosts.iter().enumerate() {
        filter.hosts.push(expand_maintenance_field(
            host,
            target,
            &format!("retention.filter.hosts[{index}]"),
        )?);
    }
    // The snapshot needs the profile tag and every tag of the filter (FR-RP-08, ADR-0034).
    filter.all_tags.extend(profile.profile_tag.iter().cloned());
    for (index, tag) in retention.filter.tags.iter().enumerate() {
        filter.all_tags.push(expand_maintenance_tag(
            tag,
            target,
            &format!("retention.filter.tags[{index}]"),
        )?);
    }
    for (index, path) in retention.filter.paths.iter().enumerate() {
        filter.paths.push(expand_maintenance_field(
            path,
            target,
            &format!("retention.filter.paths[{index}]"),
        )?);
    }

    Ok(Step {
        step_id: "forget".to_owned(),
        timeout_seconds: 0,
        kind: Some(step::Kind::Forget(ForgetStep {
            repository_id: repository_id.to_owned(),
            keep_last: retention.keep_last,
            keep_hourly: retention.keep_hourly,
            keep_daily: retention.keep_daily,
            keep_weekly: retention.keep_weekly,
            keep_monthly: retention.keep_monthly,
            keep_yearly: retention.keep_yearly,
            keep_within,
            keep_tags,
            group_by: retention
                .group_by
                .iter()
                .copied()
                .map(group_by_flag)
                .collect(),
            filter: Some(filter),
            retry_lock: true,
            priority: process_priority(profile.options.priority) as i32,
        })),
    })
}

fn prune_step(repository_id: &str, priority: Priority) -> Step {
    Step {
        step_id: "prune".to_owned(),
        timeout_seconds: 0,
        kind: Some(step::Kind::Prune(PruneStep {
            repository_id: repository_id.to_owned(),
            max_unused: String::new(),
            max_repack_size: String::new(),
            retry_lock: true,
            priority: process_priority(priority) as i32,
        })),
    }
}

fn check_step(
    repository_id: &str,
    check: &CheckOptions,
    priority: Priority,
    target: &TargetFacts,
) -> Result<Step, CompileError> {
    Ok(Step {
        step_id: "check".to_owned(),
        timeout_seconds: 0,
        kind: Some(step::Kind::Check(CheckStep {
            repository_id: repository_id.to_owned(),
            read_data_subset: expand_maintenance_field(
                &check.read_data_subset,
                target,
                "check.read_data_subset",
            )?,
            retry_lock: true,
            priority: process_priority(priority) as i32,
        })),
    })
}

fn group_by_flag(group: GroupBy) -> i32 {
    match group {
        GroupBy::Host => ForgetGroupBy::Host as i32,
        GroupBy::Paths => ForgetGroupBy::Paths as i32,
        GroupBy::Tags => ForgetGroupBy::Tags as i32,
    }
}

fn expand_field(value: &str, target: &TargetFacts, field: &str) -> Result<String, CompileError> {
    expand_with(template::expand(value, target), field)
}

/// A leading variable can give the root of a backup path, so the root check runs after the
/// expansion (FR-PF-10).
fn expand_path(value: &str, target: &TargetFacts, field: &str) -> Result<String, CompileError> {
    let expanded = expand_field(value, target, field)?;
    if !restichub_proto::validate::is_absolute_path(&expanded) {
        return Err(CompileError::InvalidValue {
            field: FieldPath::new(field),
        });
    }
    Ok(expanded)
}

/// Expands a field of the retention or of the check (ADR-0034, ADR-0047).
///
/// One maintenance step serves every host of the plans of a repository, so a value that depends on
/// one host has no single meaning there.
fn expand_maintenance_field(
    value: &str,
    target: &TargetFacts,
    field: &str,
) -> Result<String, CompileError> {
    expand_with(template::expand_without_parameters(value, target), field)
}

fn expand_with(
    expanded: Result<String, TemplateError>,
    field: &str,
) -> Result<String, CompileError> {
    let expanded = expanded.map_err(|error| template_error(error, field))?;
    if restichub_proto::validate::has_forbidden(&expanded) {
        return Err(CompileError::InvalidValue {
            field: FieldPath::new(field),
        });
    }
    Ok(expanded)
}

/// Expands a tag and rejects the forms that restic reads differently: an empty
/// tag, a comma and surrounding space (AC-PR-08). A template may expand to the
/// reserved prefix, so the check runs after the expansion (FR-RP-08).
fn expand_tag(value: &str, target: &TargetFacts, field: &str) -> Result<String, CompileError> {
    check_tag(expand_field(value, target, field)?, field)
}

/// Expands a tag of the retention without a parameter (ADR-0034, ADR-0047).
fn expand_maintenance_tag(
    value: &str,
    target: &TargetFacts,
    field: &str,
) -> Result<String, CompileError> {
    check_tag(expand_maintenance_field(value, target, field)?, field)
}

fn check_tag(expanded: String, field: &str) -> Result<String, CompileError> {
    if expanded.is_empty()
        || expanded.contains(',')
        || expanded.trim() != expanded
        || expanded
            .to_ascii_lowercase()
            .starts_with(RESERVED_TAG_PREFIX)
    {
        return Err(CompileError::InvalidValue {
            field: FieldPath::new(field),
        });
    }
    Ok(expanded)
}

fn template_error(error: TemplateError, field: &str) -> CompileError {
    let field = FieldPath::new(field);
    match error {
        TemplateError::UnknownVariable { name } => CompileError::UnknownVariable { field, name },
        TemplateError::MissingLabel { key } => CompileError::MissingLabel { field, key },
        TemplateError::InvalidDate { format } => CompileError::InvalidDate { field, format },
        TemplateError::Unterminated => CompileError::UnterminatedTemplate { field },
        TemplateError::MissingParameter { name } => CompileError::MissingParameter { field, name },
        TemplateError::SecretParameter { name } => {
            CompileError::SecretParameterInTemplate { field, name }
        }
        TemplateError::ParameterNotAllowed { name } => {
            CompileError::ParameterNotAllowed { field, name }
        }
    }
}

fn check_contract(steps: &[PlannedStep], repository_id: &str) -> Result<(), CompileError> {
    // The caller names the repository, not its location. The control plane validates the real
    // location when it assembles the job, so this placeholder only satisfies the shared contract.
    let job = Job {
        job_id: "compile".to_owned(),
        tenant_id: "compile".to_owned(),
        agent_id: "compile".to_owned(),
        repositories: vec![RepositoryAccess {
            repository_id: repository_id.to_owned(),
            location: "/".to_owned(),
            ..RepositoryAccess::default()
        }],
        steps: steps.iter().map(|planned| planned.step.clone()).collect(),
        ..Job::default()
    };
    crate::job::ValidatedJob::new(job)
        .map(|_| ())
        .map_err(|rejection| CompileError::StepsRejected {
            reason: rejection.reason,
        })
}

#[cfg(test)]
mod priority_tests;
#[cfg(test)]
mod tests;
