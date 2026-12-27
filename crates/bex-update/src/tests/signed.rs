//! Signed with a pair of keys that was made for this and thrown away: nobody can sign anything new with it.

/// What is behind the names and hashes below.
pub const EXE: &[u8] = b"MZ the bytes of a new bex.exe";

pub const KEY: &str =
    "wgUq3/EGNqR5GD7EB4Dwi8v9vZvGF2UfoNCdPkZzWdDmYeKSFrZ/FQn5BcXz4OGTF3lEZIsubz7JiBIIaMFd7w==";

/// 9.0.10 for both kinds of processor, with fields that this Bex doesn't know.
pub const OFFER: &str = concat!(
    "bex-update 1\n",
    "9XxdPBA7FQtLXCsEheikbN5M95w34tlrp6hHBQyzmuE9tPXgvhUMe2+5S6NlpT81p0lKacTk4HnICAYsh42yzQ==\n",
    r#"{"version":"9.0.10","exes":{"x64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf","patch":{"from":"9.0.9"}},"arm64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf","patch":{"from":"9.0.9"}}},"notes":["what is new"]}"#,
    "\n"
);

/// The same, signed by somebody else.
pub const OTHER_KEY: &str = concat!(
    "bex-update 1\n",
    "CbyFsPbU3W9HR2RJ0KnWQaJvsZQFFa3arYlolkTt0aPwqO4XtNbZXPnhnL0pYpGDvn1dilW1+NBM0MjQeVQUiQ==\n",
    r#"{"version":"9.0.10","exes":{"x64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"},"arm64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"}}}"#,
    "\n"
);

/// An old version.
pub const OLD: &str = concat!(
    "bex-update 1\n",
    "Py3CRtYF+3UPDWyD4Rtnnyu+H16Unslmw/2eF+yrnOYZx/gRjLPM4AjNYBy6gOVvCJqMRGV6NDNAxC7CFJscFw==\n",
    r#"{"version":"0.0.1","exes":{"x64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"},"arm64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"}}}"#,
    "\n"
);

/// Only for a processor that doesn't exist, in a form that this Bex doesn't know.
pub const ELSEWHERE: &str = concat!(
    "bex-update 1\n",
    "4vFruUtJ5uGwJVMXsfIduWHlQUXayFBZE2c6VWUDg+lJ8Mi/1Il2vvy3KZVXre+ph9jV+O3PGXKJfrSNcOzgGA==\n",
    r#"{"version":"9.0.10","exes":{"x65":7}}"#,
    "\n"
);

/// The name of the file is a path.
pub const PATH: &str = concat!(
    "bex-update 1\n",
    "4+9w8bwH9LwJ8/21KUKM+wL4z6bNxph/2OwyG3li0EYdbrL/vTLVn9wl8I5pTBHRvZQcDRLdflvQL/t4OvwmaQ==\n",
    r#"{"version":"9.0.10","exes":{"x64":{"file":"../bex.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"},"arm64":{"file":"../bex.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"}}}"#,
    "\n"
);

/// Right in everything but the version.
pub const NO_VERSION: &str = concat!(
    "bex-update 1\n",
    "MBIcuUZJanYSouDqWfTI4NqFsq1JYODe8EH+U2HuLz/X36dokKbRb+rcwAXOsYY7L6VM3uWJjt30rHVJejuV5g==\n",
    r#"{"version":"9.0","exes":{"x64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"},"arm64":{"file":"bex-9.0.10-x64.exe","size":29,"sha256":"fee85d33c48b0c42cf2645076815ea137c227086e3cfc0cec8bdc355c232b2cf"}}}"#,
    "\n"
);
