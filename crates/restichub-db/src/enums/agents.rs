use super::closed_set;

closed_set! {
    pub enum AgentStatus {
        /// Accepted at each handshake and each stream open.
        Active = "active",
        /// The stream layer refuses the agent and closes an open stream (FR-ID-04).
        Revoked = "revoked",
    }
}

closed_set! {
    /// Whether a host trusts scripts from the control plane.
    pub enum ServerScriptsState {
        /// The agent does not report the state. The control plane treats it as disabled.
        Unknown = "unknown",
        /// The host administrator did not turn the mode on. This is the default.
        Disabled = "disabled",
        Enabled = "enabled",
        /// Another account can change the setting file, so the mode is off.
        Insecure = "insecure",
    }
}

closed_set! {
    /// The role of a certificate authority (ADR-0026). The string value is part of the associated
    /// data of the wrapped key; do not change it.
    pub enum CaRole {
        Root = "root",
        Issuing = "issuing",
    }
}

closed_set! {
    /// The role of a job signing key (ADR-0026, section Job signing keys). The string value is part of
    /// the associated data of the wrapped key; do not change it.
    pub enum SigningKeyRole {
        /// Signs the jobs now.
        Current = "current",
        /// Delivered to the agents and promoted on the next rotation.
        Next = "next",
    }
}
