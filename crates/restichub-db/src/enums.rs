//! The closed sets that the control plane stores (ADR-0023).

mod access;
mod agents;
mod jobs;
mod schedule;
mod settings;

pub use access::{ActorType, AdminState, Role, TenantStatus};
pub use agents::{AgentStatus, CaRole, ServerScriptsState, SigningKeyRole};
pub use jobs::{
    JobKind, JobResultCode, JobStatus, LogLevel, LogStream, PlannedKind, PlannedPhase, StepStatus,
};
pub(crate) use jobs::{exclusive_lock_kinds, shared_kinds};
pub use schedule::{MaintenanceTask, MissedRunPolicy, ScheduleFailureReason};
pub use settings::{BackendKind, ParameterKind, SecretUsageKind};

/// Declares an enum and the string of each variant.
///
/// The string is the value in the text column, in JSON and in the API. Do not change a string: the
/// stored rows and the API clients hold it.
macro_rules! closed_set {
    (
        $(#[$($attribute:tt)+])*
        pub enum $name:ident {
            $(
                $(#[$($variant_attribute:tt)+])*
                $variant:ident = $text:tt,
            )+
        }
    ) => {
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            serde::Serialize,
            serde::Deserialize,
            utoipa::ToSchema,
            sqlx::Type,
        )]
        #[sqlx(type_name = "text")]
        $(#[$($attribute)+])*
        pub enum $name {
            $(
                $(#[$($variant_attribute)+])*
                #[serde(rename = $text)]
                #[sqlx(rename = $text)]
                $variant,
            )+
        }

        impl $name {
            pub const ALL: [Self; [$($text),+].len()] = [$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }

            /// `None` on an unknown string.
            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}
pub(crate) use closed_set;

#[cfg(test)]
mod tests;
