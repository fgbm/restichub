use super::closed_set;

closed_set! {
    /// What an actor may do in the tenant.
    pub enum Role {
        PlatformAdmin = "platform_admin",
        Admin = "admin",
        Operator = "operator",
        Viewer = "viewer",
    }
}

impl Role {
    /// Higher roles include the lower roles.
    pub fn rank(self) -> u8 {
        match self {
            Self::PlatformAdmin => 4,
            Self::Admin => 3,
            Self::Operator => 2,
            Self::Viewer => 1,
        }
    }

    pub fn allows(self, minimum: Self) -> bool {
        self.rank() >= minimum.rank()
    }

    /// Used by the count of the last Admin.
    pub fn is_admin(self) -> bool {
        matches!(self, Self::Admin | Self::PlatformAdmin)
    }
}

closed_set! {
    /// Tenant status.
    pub enum TenantStatus {
        Active = "active",
        /// Cannot sign in; its API tokens fail (AC-TN-03).
        Suspended = "suspended",
        /// Keeps its rows; the retention task removes them later.
        Deleted = "deleted",
    }
}

closed_set! {
    /// Administrator state of a tenant, derived from the memberships.
    ///
    /// The control plane computes the state from the memberships, and it is not stored, so it cannot
    /// drift. An active Admin count of zero gives `none`.
    pub enum AdminState {
        None = "none",
        Present = "present",
    }
}

impl AdminState {
    /// Zero active administrators give [`AdminState::None`].
    pub fn from_active_admins(count: i64) -> Self {
        if count == 0 {
            Self::None
        } else {
            Self::Present
        }
    }
}

closed_set! {
    /// Audit actor type (ADR-0023, section Audit log).
    pub enum ActorType {
        User = "user",
        ApiToken = "api_token",
        Agent = "agent",
        System = "system",
    }
}
