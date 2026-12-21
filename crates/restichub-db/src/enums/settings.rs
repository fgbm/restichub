use super::closed_set;

closed_set! {
    /// A closed set of repository backends (FR-RP-01).
    ///
    /// The MVP backends are S3-compatible, rest-server and a local path (ADR-0022). The string value of
    /// each variant is the stored value of the `backend` column. It is stable: do not change a string.
    pub enum BackendKind {
        /// An S3-compatible object store such as MinIO or Ceph.
        S3 = "s3",
        /// A rest-server reached over plain HTTP or over TLS.
        Rest = "rest",
        /// A path on the host of the agent that runs the job.
        Local = "local",
    }
}

closed_set! {
    /// The kind of a parameter of a profile and of its value.
    pub enum ParameterKind {
        /// A value that a template field expands and that a person may read.
        Text = "text",
        /// A reference to a secret of the purpose `hook_secret`.
        Secret = "secret",
    }
}

closed_set! {
    /// The kind of the object that references a secret.
    pub enum SecretUsageKind {
        Repository = "repository",
        Channel = "channel",
        Profile = "profile",
        JobTemplate = "job_template",
        /// A value on a machine that the tenant enrolled (FR-PF-10).
        Host = "host",
        /// A value that overrides the value of the host for one plan (FR-PF-10).
        Plan = "plan",
    }
}
