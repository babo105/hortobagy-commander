use std::{fmt, io};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Not a container, or not a key file.
    Foreign,
    /// Made by a newer program: the version of the format and the cipher suite.
    Newer(u16, u16),
    /// No key slot opens with this.
    WrongKey,
    Damaged(&'static str),
    /// Opening would take this much memory in MiB; see `Limits`.
    Costly(u64),
    /// Another program has it open, or files in it are being read or written.
    Busy,
    /// The file has changed under us, for example by a synchronizing program.
    Changed,
    ReadOnly,
    /// All key slots are taken, or the last one was to be removed.
    Slots(&'static str),
    Stopped,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(e) => e.fmt(f),
            Error::Foreign => f.write_str("This is not an encrypted container"),
            Error::Newer(v, s) => write!(f, "A newer program made this (format {v}, ciphers {s}). Update this one."),
            Error::WrongKey => f.write_str("Wrong password or key"),
            Error::Damaged(what) => write!(f, "The container is damaged: {what}"),
            Error::Costly(mib) => write!(f, "Opening this container takes {mib} MiB of memory"),
            Error::Busy => f.write_str("The container is in use"),
            Error::Changed => f.write_str("Another program has changed the container. Close it and open it again."),
            Error::ReadOnly => f.write_str("The container is read-only"),
            Error::Slots(what) => f.write_str(what),
            Error::Stopped => f.write_str("Stopped"),
        }
    }
}

impl std::error::Error for Error {}

/// ERROR_LOCK_VIOLATION: the file is locked through another handle.
pub(crate) fn locked(e: &io::Error) -> bool {
    cfg!(windows) && e.raw_os_error() == Some(33)
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        // An error of this crate that has been through a `Read` or a `Write`.
        match e.downcast::<Error>() {
            Ok(e) => e,
            Err(e) if locked(&e) => Error::Busy,
            Err(e) => Error::Io(e),
        }
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> io::Error {
        let kind = match &e {
            Error::Io(_) => {
                let Error::Io(e) = e else { unreachable!() };
                return e;
            }
            Error::Damaged(_) | Error::Foreign => io::ErrorKind::InvalidData,
            Error::ReadOnly => io::ErrorKind::ReadOnlyFilesystem,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, e)
    }
}
