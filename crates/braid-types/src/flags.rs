//! Declared instance feature flags and immutable inputs to core decisions.

use crate::Versioned;

/// Operator metadata for a declared flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlagSpec {
    /// Stable name used by operators and persisted in storage and audit.
    pub name: &'static str,
    /// Effective state when no override is stored.
    pub default: bool,
    /// Team responsible for the flag.
    pub owner: &'static str,
    /// Milestone by which the flag should be removed.
    pub removal_milestone: &'static str,
}

macro_rules! flags {
    ($($(#[$doc:meta])* $flag:ident => ($name:literal, $default:literal, $owner:literal, $removal:literal)),+ $(,)?) => {
        /// The closed set of flags available to production decisions.
        ///
        /// ```compile_fail,E0599
        /// use braid_types::flags::Flag;
        /// let flag = Flag::Undeclared;
        /// ```
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Flag {
            $($(#[$doc])* $flag),+
        }

        impl Flag {
            /// All declared flags in registry order.
            pub const ALL: &[Self] = &[$(Self::$flag),+];

            /// Resolves a name at an operator or persistence boundary.
            #[deny(unreachable_patterns)]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$flag),)+
                    _ => None,
                }
            }

            /// Returns the registry entry for this flag.
            pub const fn spec(self) -> FlagSpec {
                match self {
                    $(Self::$flag => FlagSpec {
                        name: $name,
                        default: $default,
                        owner: $owner,
                        removal_milestone: $removal,
                    }),+
                }
            }
        }
    };
}

flags! {
    /// Gates the future merge queue.
    Queue => ("queue", false, "queue", "M4"),
}

/// An owned view of all declared flags at one instant.
///
/// Load it once at the boundary of a flag-dependent request or core step.
/// Pass it into the core rather than reading storage during a decision.
///
/// ```compile_fail,E0308
/// use braid_types::flags::FlagSnapshot;
/// FlagSnapshot::default().enabled("undeclared");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagSnapshot {
    overrides: [Option<Versioned<bool>>; Flag::ALL.len()],
}

impl Default for FlagSnapshot {
    fn default() -> Self {
        Self {
            overrides: [None; Flag::ALL.len()],
        }
    }
}

impl FlagSnapshot {
    /// Builds a snapshot from a reader that holds one consistent view.
    /// Absence uses the registry default; read errors abort the snapshot.
    pub fn try_from_fn<E>(
        mut read_override: impl FnMut(Flag) -> Result<Option<Versioned<bool>>, E>,
    ) -> Result<Self, E> {
        let mut snapshot = Self::default();
        for &flag in Flag::ALL {
            snapshot.overrides[flag as usize] = read_override(flag)?;
        }
        Ok(snapshot)
    }

    /// Effective state of a declared flag.
    pub fn enabled(&self, flag: Flag) -> bool {
        self.override_for(flag)
            .map_or(flag.spec().default, |stored| stored.value)
    }

    /// Stored override, including the version used for a compare-and-set.
    pub fn override_for(&self, flag: Flag) -> Option<Versioned<bool>> {
        self.overrides[flag as usize]
    }
}
