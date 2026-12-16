use super::Failure;
use serde::{Deserialize, Serialize};
use std::io;

macro_rules! codes {
    ($type:ident, $($variant:ident => $code:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
        pub enum $type {
            $(#[serde(rename = $code)] $variant),+
        }
        impl $type {
            pub fn name(self) -> &'static str {
                match self { $(Self::$variant => $code),+ }
            }
        }
    };
}
codes!(Stage, Connect=>"connect", Cache=>"cache", Fetch=>"fetch", Resolve=>"resolve",
    CheckoutCreate=>"checkout_create", CheckoutWrite=>"checkout_write", Manifest=>"manifest",
    Publish=>"publish", Verify=>"verify", Cleanup=>"cleanup");
codes!(Reason, Access=>"access", Fetch=>"fetch", MissingBranch=>"missing_branch", Tree=>"tree",
    Limit=>"limit", Storage=>"storage", Timeout=>"timeout", Cancelled=>"cancelled",
    NoSpace=>"no_space", Quota=>"quota", Permission=>"permission", ReadOnly=>"read_only", Io=>"io");
codes!(Storage, Cache=>"cache", Checkout=>"checkout");
codes!(Cleanup, Reclaimed=>"reclaimed", NoEligible=>"no_eligible", Insufficient=>"insufficient", Failed=>"failed");
codes!(Errno, NoSpace=>"ENOSPC", Quota=>"EDQUOT", Permission=>"EPERM", Access=>"EACCES",
    ReadOnly=>"EROFS", Io=>"EIO", Missing=>"ENOENT");

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub stage: Stage,
    pub reason: Reason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage: Option<Storage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errno: Option<Errno>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<Cleanup>,
    pub retried: bool,
    #[serde(default)]
    pub reclaimed_bytes: u64,
}

impl Diagnostic {
    pub fn new(stage: Stage, reason: Reason) -> Self {
        Self {
            stage,
            reason,
            storage: None,
            errno: None,
            cleanup: None,
            retried: false,
            reclaimed_bytes: 0,
        }
    }
}

impl Failure {
    pub(crate) fn name(self) -> String {
        match self.diagnostic().reason {
            Reason::NoSpace
            | Reason::Quota
            | Reason::Permission
            | Reason::ReadOnly
            | Reason::Io => "storage",
            reason => reason.name(),
        }
        .into()
    }

    pub(crate) fn diagnostic(self) -> Diagnostic {
        let (stage, reason) = match self {
            Self::Detail(d) => return d,
            Self::Access => (Stage::Connect, Reason::Access),
            Self::Fetch => (Stage::Fetch, Reason::Fetch),
            Self::MissingBranch => (Stage::Resolve, Reason::MissingBranch),
            Self::Tree => (Stage::Verify, Reason::Tree),
            Self::Limit => (Stage::Connect, Reason::Limit),
            Self::Storage => (Stage::Connect, Reason::Storage),
            Self::Timeout => (Stage::Connect, Reason::Timeout),
            Self::Cancelled => (Stage::Connect, Reason::Cancelled),
        };
        Diagnostic::new(stage, reason)
    }

    pub(crate) fn at(self, stage: Stage, storage: Storage) -> Self {
        let mut d = self.diagnostic();
        if d.storage.is_none() {
            d.stage = stage;
            d.storage = Some(storage);
        }
        Self::Detail(d)
    }

    pub(crate) fn io(stage: Stage, storage: Storage, error: io::Error) -> Self {
        Self::from(error).at(stage, storage)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        use rustix::io::Errno as Os;
        let (reason, errno) = match Os::from_io_error(&error) {
            Some(Os::NOSPC) => (Reason::NoSpace, Some(Errno::NoSpace)),
            Some(Os::DQUOT) => (Reason::Quota, Some(Errno::Quota)),
            Some(Os::ACCESS) => (Reason::Permission, Some(Errno::Access)),
            Some(Os::PERM) => (Reason::Permission, Some(Errno::Permission)),
            Some(Os::ROFS) => (Reason::ReadOnly, Some(Errno::ReadOnly)),
            Some(Os::IO) => (Reason::Io, Some(Errno::Io)),
            Some(Os::NOENT) => (Reason::Io, Some(Errno::Missing)),
            _ => (Reason::Io, None),
        };
        Self::Detail(Diagnostic {
            errno,
            ..Diagnostic::new(Stage::Connect, reason)
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub(crate) struct Pressure {
    pub high: u8,
    pub low: u8,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct CleanupReport {
    pub result: Cleanup,
    pub reclaimed_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::Errno as Os;
    #[test]
    fn preserves_known_errors_and_never_serializes_raw_diagnostics() {
        for (os, code, reason) in [
            (Os::PERM, "EPERM", Reason::Permission),
            (Os::ACCESS, "EACCES", Reason::Permission),
            (Os::ROFS, "EROFS", Reason::ReadOnly),
            (Os::NOENT, "ENOENT", Reason::Io),
            (Os::IO, "EIO", Reason::Io),
            (Os::DQUOT, "EDQUOT", Reason::Quota),
            (Os::NOSPC, "ENOSPC", Reason::NoSpace),
        ] {
            let failure = Failure::io(Stage::Publish, Storage::Checkout, os.into());
            let d = failure.diagnostic();
            assert_eq!(d.errno.unwrap().name(), code);
            assert_eq!(d.reason, reason);
            assert_eq!(failure.name(), "storage");
            assert_eq!(d.stage, Stage::Publish);
        }
        let error = Failure::from(io::Error::other("secret"));
        assert!(!serde_json::to_string(&error).unwrap().contains("secret"));
        for failure in [Failure::Storage, Failure::Timeout, Failure::Cancelled] {
            assert_eq!(failure.diagnostic().stage, Stage::Connect);
        }
    }
}
