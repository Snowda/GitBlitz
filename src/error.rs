use std::error::Error as StdError;
use std::fmt::{Display, Formatter, Result as FmtResult};
use std::io::{Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use arrayvec::ArrayString;

use crate::object_format::OID_HEX_MAX;
use crate::objects::Oid;

/// Why the file path declined to answer; each one sends [`crate::git_dir`]/[`crate::head`] to `git`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissReason {
	/// The caller's [`crate::GitEnv`] sets a `GIT_*` variable that redirects git, named in [`Miss::path`].
	GitEnv,
	NotADirectory,
	NotARepo,
	BareCandidate,
	BadGitFile,
	NoHead,
	Reftable,
	UnsupportedRef,
	SymbolicRef,
	Unborn,
	Malformed,
	/// An index this reader does not settle: an unknown version, split or sparse, or unmerged.
	UnsupportedIndex,
	/// `index.lock` exists: a writer is replacing the index right now.
	IndexLocked,
	/// A repository nested in the work tree, which `ls-files` lists as one directory entry.
	NestedRepo,
	/// `dir` is more directory levels below the work tree top than the ignore check holds.
	DirDepth,
	/// A SHA-256 repository: its index entries are wider than this reader parses.
	ObjectFormat,
	MissingObject,
	Alternates,
	ReplaceRefs,
	UnsupportedPack,
	DeltaChain,
	/// A path `ls-tree` would read as a pattern, normalise, or match together with another path.
	Pathspec,
	NotATree,
	Io(ErrorKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Miss {
	pub path: PathBuf,
	pub reason: MissReason,
}

impl Display for Miss {
	fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
		return write!(f, "{:?} at {}", self.reason, self.path.display());
	}
}

impl StdError for Miss {}

impl Miss {
	#[must_use]
	pub fn new(path: &Path, reason: MissReason) -> Self {
		return Self { path: path.to_path_buf(), reason };
	}

	#[must_use]
	pub fn io(path: &Path, err: &IoError) -> Self {
		return Self::new(path, MissReason::Io(err.kind()));
	}
}

/// Both the file reader and the `git` fallback failed; [`Cause`] says how git failed.
#[derive(Debug)]
pub struct Error {
	pub dir: PathBuf,
	pub args: &'static [&'static str],
	pub miss: Miss,
	pub cause: Cause,
}

impl Display for Error {
	fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
		f.write_str("`git ")?;
		self.args.iter().enumerate().try_for_each(|(at, arg): (usize, &&str)| {
			return if at == 0 { f.write_str(arg) } else { write!(f, " {arg}") };
		})?;
		return write!(f, "` in {} {} (file reader missed: {})", self.dir.display(), self.cause, self.miss);
	}
}

impl StdError for Error {}

#[derive(Debug)]
pub enum Cause {
	Spawn(IoError),
	Exit { status: ExitStatus, stderr: String },
	NotUtf8,
	NotAnOid(usize),
	// Boxed so the excerpt does not widen every `Result<_, Error>`.
	Unparsed(Box<Unparsed>),
}

impl Display for Cause {
	fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
		return match self {
			Self::Spawn(err) => write!(f, "could not start: {err}"),
			Self::Exit { status, stderr } => write!(f, "exited {status}: {stderr}"),
			Self::NotUtf8 => f.write_str("printed non-UTF-8 output"),
			Self::NotAnOid(len) => {
				write!(f, "printed {len} bytes, more than the {} hex digits of an object id", OID_HEX_MAX)
			}
			Self::Unparsed(unparsed) => write!(f, "printed output GitBlitz does not parse: {unparsed}"),
		};
	}
}

impl StdError for Cause {}

/// The most bytes of a bad line or record that [`Unparsed`] keeps; a longer one ends in `…`.
pub const EXCERPT_MAX: usize = 120;
const ELLIPSIS: char = '…';

/// Git output this does not parse, with an excerpt of the line or record at fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unparsed {
	NotUtf8(&'static str),
	Count { lines: usize, ids: usize },
	Line(ArrayString<EXCERPT_MAX>),
	Truncated,
	Object(Oid, &'static str),
	Record(ArrayString<EXCERPT_MAX>),
}

impl Unparsed {
	#[must_use]
	pub fn line(text: &str) -> Self {
		return Self::Line(excerpt(text));
	}

	#[must_use]
	pub fn record(text: &str) -> Self {
		return Self::Record(excerpt(text));
	}
}

impl Display for Unparsed {
	fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
		return match self {
			Self::NotUtf8(what) => write!(f, "non-UTF-8 {what}"),
			Self::Count { lines, ids } => write!(f, "{lines} lines for {ids} ids"),
			Self::Line(line) => write!(f, "batch line {:?}", line.as_str()),
			Self::Truncated => f.write_str("truncated batch header"),
			Self::Object(oid, what) => write!(f, "{oid} {what}"),
			Self::Record(text) => write!(f, "ls-tree record {:?}", text.as_str()),
		};
	}
}

// `text` whole when it fits, else its longest head that leaves room for the ellipsis, cut on a char boundary.
fn excerpt(text: &str) -> ArrayString<EXCERPT_MAX> {
	if let Ok(whole) = ArrayString::from(text) {
		return whole;
	}
	let room: usize = EXCERPT_MAX - ELLIPSIS.len_utf8();
	let end: usize = (0..=room).rev().find(|&at| return text.is_char_boundary(at)).unwrap_or_default();
	let mut cut: ArrayString<EXCERPT_MAX> = ArrayString::from(text.get(..end).unwrap_or_default()).unwrap_or_default();
	cut.push(ELLIPSIS);
	return cut;
}

#[cfg(test)]
mod tests {
	use std::io::{Error as IoError, ErrorKind};
	use std::path::Path;
	use std::process::ExitStatus;

	use super::{Cause, Error, Miss, MissReason, Unparsed};

	#[cfg(windows)]
	fn status() -> ExitStatus {
		use std::os::windows::process::ExitStatusExt;
		return ExitStatus::from_raw(1);
	}

	#[cfg(unix)]
	fn status() -> ExitStatus {
		use std::os::unix::process::ExitStatusExt;
		return ExitStatus::from_raw(1 << 8);
	}

	#[test]
	fn messages_name_every_part() {
		let dir: &Path = Path::new("repo");
		let miss: Miss = Miss::new(Path::new("repo/.git"), MissReason::Io(ErrorKind::NotFound));
		assert_eq!(miss.to_string(), "Io(NotFound) at repo/.git");
		let spawn: Cause = Cause::Spawn(IoError::new(ErrorKind::NotFound, "no git"));
		assert_eq!(spawn.to_string(), "could not start: no git");
		let exit: Cause = Cause::Exit { status: status(), stderr: "boom".to_owned() };
		assert_eq!(exit.to_string(), format!("exited {}: boom", status()));
		assert_eq!(Cause::NotUtf8.to_string(), "printed non-UTF-8 output");
		let unparsed: Cause = Cause::Unparsed(Box::new(Unparsed::Truncated));
		assert_eq!(unparsed.to_string(), "printed output GitBlitz does not parse: truncated batch header");
		let err: Error = Error { dir: dir.to_path_buf(), args: &["rev-parse", "--git-dir"], miss, cause: Cause::NotUtf8 };
		let want: &str = "`git rev-parse --git-dir` in repo printed non-UTF-8 output (file reader missed: Io(NotFound) at repo/.git)";
		assert_eq!(err.to_string(), want);
		let bare: Error = Error { args: &[], ..err };
		assert_eq!(bare.to_string(), "`git ` in repo printed non-UTF-8 output (file reader missed: Io(NotFound) at repo/.git)");
	}
}
